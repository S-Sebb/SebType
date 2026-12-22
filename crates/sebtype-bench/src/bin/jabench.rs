//! The Japanese harness (#565, #870): types each item of a set into `JapaneseEngine` (ja-dict)
//! or `JapaneseEngine` + `with_japanese_model` (ja-core) in PC mode (`mode=pc`) or touch mode
//! (`mode=touch`).
//! Port of `android/test/japanese-lm/src/main.cpp`. Apache-2.0, SebType.
//!
//!   jabench PROFILE_DIR SET OUT [NAME=VALUE...]

use std::env;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::process;
use std::time::Instant;

use sebtype_bench::{peak_rss_kb, split_fields, unescape_newlines};
use sebtype_core::{keysym, modifier, Core, Engine, Field, Key, Lang, Page, Preedit, Settings};
use sebtype_japanese::{make_japanese, with_japanese_model, JapaneseModelPaths, JapanesePaths};

struct Options {
    engine: String,
    dict: String,
    model: String,
    mode: String,
    convert: i32,
    top: i32,
    threads: i32,
    beam: i32,
    score_count: i32,
    next_words: i32,
    rank_weight: f32,
    alone_rank_weight: f32,
    own_penalty: f32,
    alone_own_penalty: f32,
    plain_weight: f32,
    own_plain_weight: f32,
    plain_count: i32,
    confidence_margin: i32,
    session: i32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            engine: "ja-dict".to_owned(),
            dict: String::new(),
            model: String::new(),
            mode: "pc".to_owned(),
            convert: -1,
            top: 10,
            threads: 1,
            beam: 0,
            score_count: 0,
            next_words: -1,
            rank_weight: -1.0,
            alone_rank_weight: -1.0,
            own_penalty: -1.0,
            alone_own_penalty: -1.0,
            plain_weight: -1.0,
            own_plain_weight: -1.0,
            plain_count: -1,
            confidence_margin: -1,
            session: 0,
        }
    }
}

struct SessionNote {
    session_id: String,
    action: String,
    send: bool,
}

impl Default for SessionNote {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            action: "verify".to_owned(),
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
        } else if let Some(rest) = tok.strip_prefix("action=") {
            sn.action = rest.to_owned();
        }
    }
    sn
}

fn clean_candidate(s: &str) -> String {
    let head = s.split('\n').next().unwrap_or(s);
    head.chars().filter(|&c| c != '\r' && c != '\t').collect()
}

fn push_unique(list: &mut Vec<String>, text: String, limit: usize) {
    if text.is_empty() || list.len() >= limit {
        return;
    }
    if !list.iter().any(|x| x == &text) {
        list.push(text);
    }
}

enum Runner {
    Direct(Box<dyn Engine>),
    Session(Core),
}

impl Runner {
    fn engine_mut(&mut self) -> &mut dyn Engine {
        match self {
            Runner::Direct(e) => e.as_mut(),
            Runner::Session(c) => c
                .engine(Lang::Japanese)
                .expect("Japanese engine initialized in session"),
        }
    }
    fn composing(&mut self) -> bool {
        self.engine_mut().composing()
    }
    fn clear(&mut self) {
        self.engine_mut().clear();
    }
    fn take_commit(&mut self) -> String {
        match self {
            Runner::Direct(e) => e.take_commit(),
            Runner::Session(c) => c.take_commit(),
        }
    }
    fn set_context(&mut self, ctx: &str) {
        match self {
            Runner::Direct(e) => e.set_context(ctx, "", false),
            Runner::Session(c) => c.set_context(ctx, "", false),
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
    fn preedit(&mut self) -> Preedit {
        match self {
            Runner::Direct(e) => e.preedit(),
            Runner::Session(c) => c.preedit(),
        }
    }
    fn page(&mut self) -> Page {
        match self {
            Runner::Direct(e) => e.page(),
            Runner::Session(c) => c.page(),
        }
    }
    fn candidates(&mut self, max: i32) -> Vec<sebtype_core::Candidate> {
        match self {
            Runner::Direct(e) => e.candidates(max),
            Runner::Session(c) => c.candidates(max),
        }
    }
}

fn collect_pc_candidates(engine: &mut dyn Engine, converted: bool, top: i32) -> Vec<String> {
    let mut list = Vec::new();
    let limit = top.max(1) as usize;
    let pre = engine.preedit();

    if converted && engine.page().items.is_empty() {
        engine.key(&Key::press(keysym::SPACE, 0));
    }

    if converted && pre.segments.len() > 1 {
        let hi = pre
            .segments
            .iter()
            .position(|seg| seg.highlight)
            .unwrap_or(0);
        let mut head = String::new();
        for seg in &pre.segments[..hi] {
            head.push_str(&seg.text);
        }
        let mut tail = String::new();
        for seg in &pre.segments[hi + 1..] {
            tail.push_str(&seg.text);
        }
        push_unique(&mut list, clean_candidate(&pre.text()), limit);
        let p = engine.page();
        for c in &p.items {
            push_unique(
                &mut list,
                format!("{head}{}{tail}", clean_candidate(&c.text)),
                limit,
            );
        }
        return list;
    }

    if converted {
        push_unique(&mut list, clean_candidate(&pre.text()), limit);
    }

    let p = engine.page();
    for c in &p.items {
        push_unique(&mut list, clean_candidate(&c.text), limit);
    }
    if converted && list.len() < limit && p.has_next {
        engine.change_page(true);
        let p2 = engine.page();
        for c in &p2.items {
            push_unique(&mut list, clean_candidate(&c.text), limit);
        }
    }
    if list.is_empty() && !pre.is_empty() {
        push_unique(&mut list, clean_candidate(&pre.text()), limit);
    }
    list
}

fn collect_touch_candidates(engine: &mut dyn Engine, top: i32) -> Vec<String> {
    let mut list = Vec::new();
    let limit = top.max(1) as usize;
    for c in engine.candidates(top) {
        push_unique(&mut list, clean_candidate(&c.text), limit);
    }
    list
}

fn commit_target_core_ja(core_session: &mut Core, target: &str, touch: bool) -> String {
    let composing = core_session
        .engine(Lang::Japanese)
        .map_or(false, |e| e.composing());
    if !composing || target.is_empty() {
        if let Some(e) = core_session.engine(Lang::Japanese) {
            if e.composing() {
                e.clear();
            }
        }
        return String::new();
    }
    let mut committed = String::new();
    if !touch {
        for _ in 0..64 {
            let composing = core_session
                .engine(Lang::Japanese)
                .map_or(false, |e| e.composing());
            if !composing {
                break;
            }
            let pre = core_session.preedit();
            if clean_candidate(&pre.text()) == target {
                core_session.key(&Key::press(keysym::RETURN, 0));
                committed.push_str(&core_session.take_commit());
                if let Some(e) = core_session.engine(Lang::Japanese) {
                    if e.composing() {
                        e.clear();
                    }
                }
                return committed;
            }
            if pre.segments.is_empty() {
                break;
            }
            let mut focus_idx = pre.segments.len();
            let mut before = String::new();
            for (i, seg) in pre.segments.iter().enumerate() {
                if seg.highlight {
                    focus_idx = i;
                    break;
                }
                before.push_str(&clean_candidate(&seg.text));
            }
            if focus_idx >= pre.segments.len() || !target.starts_with(&before) {
                break;
            }
            let tail = &target[before.len()..];
            let find_best = |cs: &mut Core| -> i32 {
                let cands = cs.candidates(200);
                let mut best_idx: i32 = -1;
                let mut best_len: usize = 0;
                for (i, c) in cands.iter().enumerate() {
                    let t = clean_candidate(&c.text);
                    if !t.is_empty() && t.len() > best_len && tail.starts_with(&t) {
                        best_idx = i as i32;
                        best_len = t.len();
                    }
                }
                best_idx
            };
            let mut best_idx = find_best(core_session);
            if best_idx < 0 {
                'resize: for arrow in [keysym::LEFT, keysym::RIGHT] {
                    for _ in 0..4 {
                        core_session.key(&Key::press(arrow, modifier::SHIFT));
                        best_idx = find_best(core_session);
                        if best_idx >= 0 {
                            break 'resize;
                        }
                    }
                }
            }
            if best_idx < 0 {
                break;
            }
            core_session.select_candidate(best_idx);
            let after = core_session.preedit();
            if clean_candidate(&after.text()) == target {
                core_session.key(&Key::press(keysym::RETURN, 0));
                committed.push_str(&core_session.take_commit());
                if let Some(e) = core_session.engine(Lang::Japanese) {
                    if e.composing() {
                        e.clear();
                    }
                }
                return committed;
            }
            if focus_idx + 1 >= after.segments.len() {
                break;
            }
            core_session.key(&Key::press(keysym::RIGHT, 0));
        }
        let composing = core_session
            .engine(Lang::Japanese)
            .map_or(false, |e| e.composing());
        if composing && clean_candidate(&core_session.preedit().text()) == target {
            core_session.key(&Key::press(keysym::RETURN, 0));
            committed.push_str(&core_session.take_commit());
        }
        if let Some(e) = core_session.engine(Lang::Japanese) {
            if e.composing() {
                e.clear();
            }
        }
        committed.push_str(&core_session.take_commit());
        return committed;
    }

    // Touch mode.
    let cands = core_session.candidates(120);
    for (i, c) in cands.iter().enumerate() {
        if clean_candidate(&c.text) == target {
            core_session.select_candidate(i as i32);
            committed.push_str(&core_session.take_commit());
            if let Some(e) = core_session.engine(Lang::Japanese) {
                if e.composing() {
                    e.clear();
                }
            }
            return committed;
        }
    }
    let mut rem = target.to_owned();
    let mut tried_convert = false;
    for _ in 0..64 {
        let composing = core_session
            .engine(Lang::Japanese)
            .map_or(false, |e| e.composing());
        if !composing || rem.is_empty() {
            break;
        }
        let cands = core_session.candidates(200);
        let mut best_idx: i32 = -1;
        let mut best_len: usize = 0;
        for (i, c) in cands.iter().enumerate() {
            let t = clean_candidate(&c.text);
            if !t.is_empty() && t.len() > best_len && rem.starts_with(&t) {
                best_idx = i as i32;
                best_len = t.len();
            }
        }
        if best_idx < 0 && !tried_convert {
            tried_convert = true;
            core_session.key(&Key::press(keysym::SPACE, 0));
            continue;
        }
        if best_idx < 0 {
            break;
        }
        core_session.select_candidate(best_idx);
        let piece = core_session.take_commit();
        committed.push_str(&piece);
        if !piece.is_empty() && rem.starts_with(&piece) {
            rem.drain(..piece.len());
        } else {
            rem.drain(..best_len);
        }
    }
    if let Some(e) = core_session.engine(Lang::Japanese) {
        if e.composing() {
            e.clear();
        }
    }
    committed.push_str(&core_session.take_commit());
    committed
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: jabench PROFILE_DIR SET OUT [NAME=VALUE...]");
        process::exit(2);
    }
    let mut opt = Options::default();
    for arg in &args[4..] {
        let kv = split_fields(arg, '=');
        if kv.len() != 2 {
            eprintln!("bad option: {arg}");
            process::exit(2);
        }
        let parse_i32 = |v: &str| -> i32 {
            v.parse().unwrap_or_else(|_| {
                eprintln!("bad option: {arg}");
                process::exit(2);
            })
        };
        let parse_f32 = |v: &str| -> f32 {
            v.parse().unwrap_or_else(|_| {
                eprintln!("bad option: {arg}");
                process::exit(2);
            })
        };
        match kv[0].as_str() {
            "engine" => opt.engine = kv[1].clone(),
            "dict" => opt.dict = kv[1].clone(),
            "model" => opt.model = kv[1].clone(),
            "mode" => opt.mode = kv[1].clone(),
            "convert" => opt.convert = parse_i32(&kv[1]),
            "top" => opt.top = parse_i32(&kv[1]),
            "threads" => opt.threads = parse_i32(&kv[1]),
            "beam" => opt.beam = parse_i32(&kv[1]),
            "scoreCount" => opt.score_count = parse_i32(&kv[1]),
            "nextWords" => opt.next_words = parse_i32(&kv[1]),
            "rankWeight" => opt.rank_weight = parse_f32(&kv[1]),
            "aloneRankWeight" => opt.alone_rank_weight = parse_f32(&kv[1]),
            "ownPenalty" => opt.own_penalty = parse_f32(&kv[1]),
            "aloneOwnPenalty" => opt.alone_own_penalty = parse_f32(&kv[1]),
            "plainWeight" => opt.plain_weight = parse_f32(&kv[1]),
            "ownPlainWeight" => opt.own_plain_weight = parse_f32(&kv[1]),
            "plainCount" => opt.plain_count = parse_i32(&kv[1]),
            "confidenceMargin" => opt.confidence_margin = parse_i32(&kv[1]),
            "session" => opt.session = parse_i32(&kv[1]),
            _ => {
                eprintln!("unknown option: {}", kv[0]);
                process::exit(2);
            }
        }
    }
    if opt.mode != "pc" && opt.mode != "touch" {
        eprintln!("invalid mode (expected pc or touch): {}", opt.mode);
        process::exit(2);
    }
    let touch = opt.mode == "touch";
    let do_convert = if opt.convert >= 0 {
        opt.convert != 0
    } else {
        !touch
    };

    // Pin wall-clock timestamps to 2025-01-01T00:00:00Z (replaces LD_PRELOAD=libfixed_clock.so)
    // while leaving monotonic latency measurements untouched.
    if env::var_os("TZ").is_none() {
        env::set_var("TZ", "UTC");
    }
    if env::var_os("SEBTYPE_FIXED_NOW").is_none() {
        env::set_var("SEBTYPE_FIXED_NOW", "1735689600");
    }

    let t_start = Instant::now();
    let mut engine: Box<dyn Engine> = if opt.engine == "ja-dict" {
        if opt.dict.is_empty() {
            eprintln!("jabench: engine=ja-dict requires dict=PATH");
            process::exit(2);
        }
        let paths = JapanesePaths {
            dict_file: opt.dict.clone(),
            user_dir: args[1].clone(),
            touch,
            ..Default::default()
        };
        make_japanese(&paths)
    } else if opt.engine == "ja-core" {
        if opt.dict.is_empty() || opt.model.is_empty() {
            eprintln!("jabench: engine=ja-core requires dict=PATH and model=PATH");
            process::exit(2);
        }
        let jpaths = JapanesePaths {
            dict_file: opt.dict.clone(),
            user_dir: args[1].clone(),
            touch,
            ..Default::default()
        };
        let base = make_japanese(&jpaths);
        let mut mpaths = JapaneseModelPaths::default();
        mpaths.model = opt.model.clone();
        mpaths.threads = opt.threads;
        mpaths.synchronous = true;
        mpaths.next_words = if opt.next_words >= 0 {
            opt.next_words != 0
        } else {
            touch
        };
        mpaths.field_text = true;
        mpaths.polling = true;
        mpaths.require_model = true;
        mpaths.beam = opt.beam;
        mpaths.score_count = opt.score_count;
        mpaths.rank_weight = opt.rank_weight;
        mpaths.alone_rank_weight = opt.alone_rank_weight;
        mpaths.own_penalty = opt.own_penalty;
        mpaths.alone_own_penalty = opt.alone_own_penalty;
        mpaths.plain_weight = opt.plain_weight;
        mpaths.own_plain_weight = opt.own_plain_weight;
        mpaths.plain_count = opt.plain_count;
        mpaths.confidence_margin = opt.confidence_margin;
        with_japanese_model(*base, mpaths, None)
    } else {
        eprintln!(
            "jabench: unknown engine (expected ja-dict or ja-core): {}",
            opt.engine
        );
        process::exit(2);
    };

    if !engine.available() {
        eprintln!(
            "jabench: {} engine failed to open (profile={})",
            opt.engine, args[1]
        );
        process::exit(1);
    }

    let mut runner = if opt.session != 0 {
        let mut cs = Settings::default();
        cs.languages = vec![Lang::Japanese];
        cs.learning = true;
        let mut eng_slot = Some(engine);
        let mut core_session = Core::with_default_clock(
            Box::new(move |lang| {
                if lang == Lang::Japanese {
                    eng_slot.take()
                } else {
                    None
                }
            }),
            cs,
        );
        core_session.set_field(Field::Text, true);
        core_session.set_scope("test.app", true);
        if !core_session
            .engine(Lang::Japanese)
            .map_or(false, |e| e.available())
        {
            eprintln!("jabench: failed to initialize Core Japanese session");
            process::exit(1);
        }
        Runner::Session(core_session)
    } else {
        engine.apply_settings(&Settings::default(), false);
        Runner::Direct(engine)
    };
    let startup_us = t_start.elapsed().as_secs_f64() * 1e6;

    let in_file = match File::open(&args[2]) {
        Ok(f) => f,
        Err(_) => {
            eprintln!("jabench: cannot open input set: {}", args[2]);
            process::exit(1);
        }
    };
    let mut out = BufWriter::new(File::create(&args[3]).unwrap_or_else(|_| {
        eprintln!("jabench: cannot open output: {}", args[3]);
        process::exit(1);
    }));
    let mut keys_out = BufWriter::new(
        File::create(format!("{}.keys", args[3])).unwrap_or_else(|_| {
            eprintln!("jabench: cannot open output: {}", args[3]);
            process::exit(1);
        }),
    );
    let _ = writeln!(keys_out, "startup {startup_us}");

    let mut prev_session = String::new();
    let mut session_failed = false;
    let mut setup_failures = 0usize;
    let mut next_history_mismatches = 0usize;

    for line_res in BufReader::new(in_file).lines() {
        let line = line_res.unwrap_or_else(|e| {
            eprintln!("jabench: read error: {e}");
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

        let mut sn = SessionNote::default();
        if let Runner::Session(ref mut cs) = runner {
            sn = parse_session_note(note);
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
                let _ = writeln!(out, "-2\t{keys}\t{target}\t");
                continue;
            }
            if sn.action == "forget" {
                cs.forget();
                if keys.is_empty() {
                    let _ = writeln!(out, "-1\t{keys}\t{target}\t");
                    continue;
                }
            }
            if runner.composing() {
                runner.clear();
            }
            let _ = runner.take_commit();
            runner.set_context(&context);
        } else {
            runner.clear();
            let _ = runner.take_commit();
            runner.set_context(&context);
        }

        let list: Vec<String>;
        if keys.is_empty() {
            if !touch {
                eprintln!("jabench: empty keys (next-word) require mode=touch");
                process::exit(2);
            }
            let Some((prev_romaji, prev_surface)) = note.split_once('|') else {
                eprintln!("jabench: next-word item missing romaji|surface note: {note}");
                process::exit(2);
            };
            if prev_romaji.is_empty() || prev_surface.is_empty() {
                eprintln!("jabench: next-word item missing romaji|surface note: {note}");
                process::exit(2);
            }
            for &b in prev_romaji.as_bytes() {
                runner.key(&Key::press(b as u32, 0));
            }
            let prev_cands = runner.candidates(20);
            let pick = prev_cands
                .iter()
                .position(|c| clean_candidate(&c.text) == prev_surface);
            let Some(pick_idx) = pick else {
                next_history_mismatches += 1;
                let _ = writeln!(out, "-2\t{keys}\t{target}\t");
                continue;
            };
            let t0 = Instant::now();
            let committed = match runner {
                Runner::Session(ref mut cs) => {
                    cs.select_candidate(pick_idx as i32);
                    cs.take_commit()
                }
                Runner::Direct(ref mut eng) => {
                    eng.select_at(pick_idx as i32);
                    eng.take_commit()
                }
            };
            list = collect_touch_candidates(runner.engine_mut(), opt.top);
            let us = t0.elapsed().as_secs_f64() * 1e6;
            if committed != prev_surface {
                next_history_mismatches += 1;
                let _ = writeln!(out, "-2\t{keys}\t{target}\t");
                continue;
            }
            let _ = writeln!(keys_out, "next {us}");
        } else {
            for &b in keys.as_bytes() {
                let t0 = Instant::now();
                runner.key(&Key::press(b as u32, 0));
                if touch {
                    let _ = runner.candidates(opt.top);
                } else {
                    let _ = runner.page();
                }
                let us = t0.elapsed().as_secs_f64() * 1e6;
                let _ = writeln!(keys_out, "key {us}");
            }
            let row_convert = do_convert && !note.contains("tag=prefix");
            if touch {
                list = collect_touch_candidates(runner.engine_mut(), opt.top);
            } else if row_convert {
                let t0 = Instant::now();
                runner.key(&Key::press(keysym::SPACE, 0));
                let _ = runner.preedit();
                let _ = runner.page();
                let us = t0.elapsed().as_secs_f64() * 1e6;
                let _ = writeln!(keys_out, "convert {us}");
                list = collect_pc_candidates(runner.engine_mut(), true, opt.top);
            } else {
                list = collect_pc_candidates(runner.engine_mut(), false, opt.top);
            }
        }

        let mut rank: i32 = -1;
        for (i, cand) in list.iter().take(opt.top.max(0) as usize).enumerate() {
            if cand == target {
                rank = i as i32;
                break;
            }
        }
        let top3 = list.iter().take(3).cloned().collect::<Vec<_>>().join("|");

        let mut out_rank = rank;
        if let Runner::Session(ref mut cs) = runner {
            if sn.action == "turn_commit" {
                let committed = commit_target_core_ja(cs, target, touch);
                if committed != *target {
                    eprintln!(
                        "jabench: turn_commit mismatch in s={} wanted=\"{}\" got=\"{}\"",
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
            } else {
                if let Some(e) = cs.engine(Lang::Japanese) {
                    if e.composing() {
                        e.clear();
                    }
                }
                let _ = cs.take_commit();
            }
        }
        let _ = writeln!(out, "{out_rank}\t{keys}\t{target}\t{top3}");
    }

    if setup_failures > 0 {
        eprintln!("jabench: ERROR: {setup_failures} turn_commit setup failure(s)");
    }
    if next_history_mismatches > 0 {
        eprintln!(
            "jabench: note: {next_history_mismatches} next-word items skipped (rank=-2: intended preceding morpheme could not be committed)"
        );
    }
    let _ = writeln!(keys_out, "rss_kb {}", peak_rss_kb());
    let _ = out.flush();
    let _ = keys_out.flush();
}
