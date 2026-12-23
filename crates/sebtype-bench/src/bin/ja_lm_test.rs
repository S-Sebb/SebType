//! `JaLm` runtime checks & parity probe CLI (`--score`, `--plain`, `--probe`, default 11 self-tests). Apache-2.0, SebType.
//!
//!   ja_lm_test MODEL.sblm
//!   ja_lm_test --score MODEL.sblm < probes.tsv
//!   ja_lm_test --plain MODEL.sblm < probes.tsv
//!   ja_lm_test --probe MODEL.sblm

use std::env;
use std::io::{self, BufRead, Write};
use std::process;

use sebtype_bench::unescape_newlines;
use sebtype_lm::{JaLm, Profile};

fn all_japanese_chars(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    s.chars().all(|ch| {
        let cp = ch as u32;
        (0x3400..=0x4dbf).contains(&cp)
            || (0x4e00..=0x9fff).contains(&cp)
            || (0x3041..=0x3096).contains(&cp)
            || (0x30a1..=0x30f6).contains(&cp)
            || cp == 0x30fc
            || cp == 0x3005
    })
}

fn score_mode(model_path: &str) -> i32 {
    let mut model = match JaLm::open(model_path, 1, true, 0, 0) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout());
    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => return 1,
        };
        if line.is_empty() {
            continue;
        }
        let Some(t1) = line.find('\t') else {
            return 2;
        };
        let Some(rel_t2) = line[t1 + 1..].find('\t') else {
            return 2;
        };
        let t2 = t1 + 1 + rel_t2;
        let ctx = unescape_newlines(&line[..t1]);
        let typed = &line[t1 + 1..t2];
        let cands: Vec<String> = line[t2 + 1..].split('|').map(ToOwned::to_owned).collect();
        if let Err(e) = model.prime(&ctx) {
            eprintln!("{e}");
            return 1;
        }
        let scores = match model.score(&ctx, typed, &cands) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        for (i, s) in scores.iter().enumerate() {
            let _ = write!(stdout, "{}{:.6}", if i > 0 { "\t" } else { "" }, s);
        }
        let _ = writeln!(stdout);
    }
    let _ = stdout.flush();
    0
}

fn plain_mode(model_path: &str) -> i32 {
    let mut model = match JaLm::open(model_path, 1, true, 0, 0) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout());
    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(_) => return 1,
        };
        if line.is_empty() {
            continue;
        }
        let Some(t1) = line.find('\t') else {
            return 2;
        };
        let ctx = unescape_newlines(&line[..t1]);
        let cands: Vec<String> = line[t1 + 1..].split('|').map(ToOwned::to_owned).collect();
        if let Err(e) = model.prime(&ctx) {
            eprintln!("{e}");
            return 1;
        }
        let scores = match model.plain(&ctx, &cands) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        };
        for (i, s) in scores.iter().enumerate() {
            let _ = write!(stdout, "{}{:.6}", if i > 0 { "\t" } else { "" }, s);
        }
        let _ = writeln!(stdout);
    }
    let _ = stdout.flush();
    0
}

fn probe_mode(model_path: &str) -> i32 {
    let mut model = match JaLm::open(model_path, 1, true, 0, 0) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let next_ctxs = [
        "お世話になっており",
        "よろしくお願いいたし",
        "ご確認のほど",
        "明日の会議は",
        "今日はいい",
    ];
    for ctx in next_ctxs {
        let ws = model.next_words(ctx, 5).expect("next_words");
        print!("next[{ctx}] ->");
        for w in ws {
            print!(" {}({:.2})", w.text, w.log_prob);
        }
        println!();
    }
    let gen_cases = [
        ("音楽を", "きく"),
        ("薬が", "きく"),
        ("話を", "きく"),
        ("川に", "はし"),
        ("ご飯を", "はし"),
        ("道の", "はし"),
        ("新しい", "すまーとふぉん"),
        ("東京から", "しんかん"),
        ("これは", "にほんg"),
    ];
    for (ctx, typed) in gen_cases {
        let gs = model.generate(ctx, typed, 4, 10).expect("generate");
        print!("gen[{ctx} | {typed}] ->");
        for g in gs {
            print!(" {}({:.2})", g.text, g.log_prob);
        }
        println!();
    }
    0
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() == 3 && args[1] == "--score" {
        process::exit(score_mode(&args[2]));
    }
    if args.len() == 3 && args[1] == "--plain" {
        process::exit(plain_mode(&args[2]));
    }
    if args.len() == 3 && args[1] == "--probe" {
        process::exit(probe_mode(&args[2]));
    }
    if args.len() != 2 {
        eprintln!("usage: ja_lm_test [--score|--plain|--probe] MODEL.sblm");
        process::exit(2);
    }

    let mut model = JaLm::open(&args[1], 1, true, 0, 0).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(1);
    });
    let mut failed = 0usize;

    // 1. Six 40-char Japanese texts (240 tree nodes) + 22 uncached prefix tokens (>256 single batch).
    let chars = concat!(
        "私達今日午後公園散歩一緒晩飯映画会話帰宅休息睡眠明朝起床仕事勉強読書筆記運動水泳歌唱音楽",
        "あいうえおかきくけこさしすせそたちつてとアイウエオカキクケコサシスセソタチツテトコーヒー日々"
    );
    let cps: Vec<String> = chars.chars().map(|c| c.to_string()).collect();
    let mut texts: Vec<String> = Vec::with_capacity(7);
    for t in 0..6 {
        let mut text = String::new();
        for c in 0..40 {
            text.push_str(&cps[(t * 7 + c) % cps.len()]);
        }
        texts.push(text);
    }
    let context = "今日はいい天気ですね。";
    let typed = "わたしはまいにちにほんごをべんきょう";
    model.prime(context).expect("prime");
    model.profile = Profile::default();
    let together = model.score(context, typed, &texts).expect("score together");
    let tree_decodes = model.profile.decodes;
    let mut tree_failed = 0usize;
    if model.profile.decodes < 1 || model.profile.tokens < 260 {
        eprintln!(
            "expected tree decode (>=1 decode, >=260 tokens), got {} decodes / {} tokens",
            model.profile.decodes, model.profile.tokens
        );
        tree_failed += 1;
    }
    for (t, text) in texts.iter().enumerate() {
        let alone = model
            .score(context, typed, std::slice::from_ref(text))
            .expect("score alone")[0];
        let diff = (together[t] - alone).abs();
        let tol = 2.0_f32.max(0.01 * alone.abs());
        if diff.is_nan() || diff >= tol {
            eprintln!(
                "text {t}: {:.3} in the tree, {:.3} alone",
                together[t], alone
            );
            tree_failed += 1;
        }
    }
    println!(
        "{}: a multi-batch tree of {} nodes scores as its texts alone ({tree_decodes} decodes)",
        if tree_failed != 0 { "FAIL" } else { "PASS" },
        texts.len() * 40
    );
    failed += tree_failed;

    // 2. A 7th text over TREE_MAX scores -inf while earlier texts stay intact.
    let mut reversed = String::new();
    for c in (0..40).rev() {
        reversed.push_str(&cps[(c * 3 + 1) % cps.len()]);
    }
    texts.push(reversed);
    let over = model.score(context, typed, &texts).expect("score over");
    let left =
        over.last().copied().unwrap_or(0.0).is_infinite() && (over[0] - together[0]).abs() < 1.0;
    println!(
        "{}: a text over the tree's room is left out",
        if left { "PASS" } else { "FAIL" }
    );
    if !left {
        failed += 1;
    }

    // 3. plain() beside score()'s example decodes aside without disturbing either.
    let short_: Vec<String> = vec!["私".into(), "渡し".into(), "わたし".into()];
    model.prime(context).expect("prime");
    let fresh = model.plain(context, &short_).expect("plain fresh");
    let _ = model.score(context, typed, &short_).expect("score warm");
    let before = model.score(context, typed, &short_).expect("score before");
    let aside = model.plain(context, &short_).expect("plain aside");
    let after = model.score(context, typed, &short_).expect("score after");
    let mut same = true;
    for t in 0..short_.len() {
        if (fresh[t] - aside[t]).abs() < 0.1 && (before[t] - after[t]).abs() < 0.1 {
            continue;
        }
        eprintln!(
            "{}: plain {:.3} fresh, {:.3} aside; score {:.3} before, {:.3} after",
            short_[t], fresh[t], aside[t], before[t], after[t]
        );
        same = false;
    }
    println!(
        "{}: plain() beside score()'s example changes neither",
        if same { "PASS" } else { "FAIL" }
    );
    if !same {
        failed += 1;
    }

    // 4. generate() emits valid Japanese script pieces, matches score(), and releases beam branches.
    let gen = model
        .generate("日本語を", "べんきょう", 4, 8)
        .expect("generate");
    let mut gen_ok = !gen.is_empty();
    for g in &gen {
        if !all_japanese_chars(&g.text) || !g.log_prob.is_finite() {
            gen_ok = false;
        }
    }
    if gen_ok {
        let rescored = model
            .score("日本語を", "べんきょう", std::slice::from_ref(&gen[0].text))
            .expect("rescore")[0];
        if (rescored - gen[0].log_prob).abs() > 0.25 {
            eprintln!(
                "generate top={} ({:.3}) != score ({:.3})",
                gen[0].text, gen[0].log_prob, rescored
            );
            gen_ok = false;
        }
        for _ in 0..8 {
            if !gen_ok {
                break;
            }
            let again = model
                .generate("日本語を", "べんきょう", 4, 8)
                .expect("gen again");
            if again.is_empty() || again[0].text != gen[0].text {
                gen_ok = false;
            }
        }
    }
    println!(
        "{}: generate() returns valid Japanese candidates and releases beam branches ({}, top={})",
        if gen_ok { "PASS" } else { "FAIL" },
        gen.len(),
        gen.first().map_or("-", |g| g.text.as_str())
    );
    if !gen_ok {
        failed += 1;
    }

    // 5. nextWords() returns valid Japanese continuations, caches empty context, and handles n=0 safely.
    let nxt_zero = model.next_words("今日は", 0).expect("next 0");
    let nxt = model.next_words("お世話になっており", 5).expect("next 5");
    let empty1 = model.next_words("", 5).expect("empty1");
    let empty2 = model.next_words("", 5).expect("empty2");
    let mut nxt_ok = nxt_zero.is_empty()
        && !nxt.is_empty()
        && !empty1.is_empty()
        && empty1.len() == empty2.len();
    for w in &nxt {
        if !all_japanese_chars(&w.text) || !w.log_prob.is_finite() {
            nxt_ok = false;
        }
    }
    for i in 0..empty1.len() {
        if !nxt_ok {
            break;
        }
        if empty1[i].text != empty2[i].text {
            nxt_ok = false;
        }
    }
    println!(
        "{}: nextWords() returns valid Japanese words (top={})",
        if nxt_ok { "PASS" } else { "FAIL" },
        nxt.first().map_or("-", |w| w.text.as_str())
    );
    if !nxt_ok {
        failed += 1;
    }

    // 6. scoreFast() preserves relative score differences on shared prefixes.
    {
        let shared_pref: Vec<String> = vec![
            "食事料を調整".into(),
            "食事量を調整".into(),
            "食事領を調整".into(),
        ];
        let sc_ctx = "食べすぎた日は翌日の";
        let sc_typed = "しょくじりょうをちょうせい";
        let s_full = model.score(sc_ctx, sc_typed, &shared_pref).expect("score");
        let s_fast = model
            .score_fast(sc_ctx, sc_typed, &shared_pref)
            .expect("score_fast");
        let mut fast_ok = s_full.len() == s_fast.len() && s_full.len() == shared_pref.len();
        if fast_ok {
            let delta0 = s_full[0] - s_fast[0];
            for i in 0..shared_pref.len() {
                if !s_fast[i].is_finite() || ((s_full[i] - s_fast[i]) - delta0).abs() > 0.05 {
                    eprintln!(
                        "scoreFast[{i}] diff mismatch: full={:.4} fast={:.4} delta0={:.4}",
                        s_full[i], s_fast[i], delta0
                    );
                    fast_ok = false;
                }
            }
        }
        println!(
            "{}: scoreFast() matches score() relative diffs on shared-prefix candidates",
            if fast_ok { "PASS" } else { "FAIL" }
        );
        if !fast_ok {
            failed += 1;
        }
    }

    // 7. KV-cache interleaving across scoreFast(), score(), generate(), plain(), and nextWordsFast().
    {
        let c1 = "川に";
        let t1 = "はし";
        let b1: Vec<String> = vec!["橋".into(), "箸".into(), "端".into()];
        let ref_score = model.score(c1, t1, &b1).expect("ref score");
        let ref_gen = model.generate(c1, t1, 2, 6).expect("ref gen");
        let _ = model.score_fast(
            "音楽を",
            "きく",
            &["聴く".into(), "聞く".into(), "効く".into()],
        );
        let _ = model.next_words_fast("今日は", &["天気".into(), "休み".into(), "仕事".into()], 3);
        let _ = model.plain("川に", &["橋".into(), "箸".into()]);
        let after_fast = model.score_fast(c1, t1, &b1).expect("after fast");
        let after_score = model.score(c1, t1, &b1).expect("after score");
        let after_gen = model.generate(c1, t1, 2, 6).expect("after gen");
        let mut inter_ok = !ref_gen.is_empty()
            && !after_gen.is_empty()
            && ref_gen[0].text == after_gen[0].text
            && after_fast.len() == b1.len()
            && after_score.len() == b1.len();
        for i in 0..b1.len() {
            if !inter_ok {
                break;
            }
            if (ref_score[i] - after_score[i]).abs() > 0.05 {
                inter_ok = false;
            }
            if ((ref_score[i] - after_fast[i]) - (ref_score[0] - after_fast[0])).abs() > 0.05 {
                inter_ok = false;
            }
        }
        println!(
            "{}: scoreFast/score/generate/plain/nextWordsFast KV-cache interleaving is safe",
            if inter_ok { "PASS" } else { "FAIL" }
        );
        if !inter_ok {
            failed += 1;
        }
    }

    // 8. nextWordsFast() ranks provided candidates cleanly.
    {
        let z = model
            .next_words_fast("今日は", &["天気".into(), "雨".into()], 0)
            .expect("nwf 0");
        let nw = model
            .next_words_fast(
                "お世話になっており",
                &["ます".into(), "ました".into(), "ません".into()],
                5,
            )
            .expect("nwf");
        let mut nwf_ok = z.is_empty() && !nw.is_empty() && nw.len() <= 5 && nw[0].text == "ます";
        for w in &nw {
            if !all_japanese_chars(&w.text) || !w.log_prob.is_finite() {
                nwf_ok = false;
            }
            if w.text == "ど" || w.text == "忘" {
                nwf_ok = false;
            }
        }
        println!(
            "{}: nextWordsFast() ranks candidates cleanly without dangling fragments (top={})",
            if nwf_ok { "PASS" } else { "FAIL" },
            nw.first().map_or("-", |w| w.text.as_str())
        );
        if !nwf_ok {
            failed += 1;
        }
    }

    // 9. Multi-line normalization (matching cjk_context.rs).
    {
        let norm_ok = model.window("今日はいい天気\n散歩しよう") == "今日はいい天気。散歩しよう"
            && model.window("今日はいい天気。\n散歩しよう") == "今日はいい天気。散歩しよう"
            && model.window("今日はいい天気！\r\n\r\n散歩しよう\n")
                == "今日はいい天気！散歩しよう。"
            && model.window("今日はいい天気\n") == "今日はいい天気。";
        println!(
            "{}: multi-line normalization joins turns with 。 without doubling punctuation",
            if norm_ok { "PASS" } else { "FAIL" }
        );
        if !norm_ok {
            failed += 1;
        }
    }

    // 10. Hysteresis context windowing past 64 & 256 chars.
    {
        let mut long_ctx = String::new();
        for i in 0..80 {
            long_ctx.push_str(&cps[i % cps.len()]);
        }
        model.prime(&long_ctx).expect("prime 80");
        let mut hyst_ok = true;
        for step in 0..5 {
            long_ctx.push_str(&cps[(80 + step) % cps.len()]);
            model.profile = Profile::default();
            model.prime(&long_ctx).expect("prime inc");
            if model.profile.tokens > 2 {
                eprintln!(
                    "expected incremental decode past 64 chars (<=2 tokens), got {}",
                    model.profile.tokens
                );
                hyst_ok = false;
            }
        }
        while long_ctx.chars().count() < 256 {
            let n = long_ctx.chars().count();
            long_ctx.push_str(&cps[n % cps.len()]);
        }
        model.prime(&long_ctx).expect("prime 256");
        long_ctx.push_str(&cps[0]); // 257 chars -> trim back to 128
        model.prime(&long_ctx).expect("prime 257");
        if model.window(&long_ctx).chars().count() != 128 {
            hyst_ok = false;
        }
        long_ctx.push_str(&cps[1]);
        model.profile = Profile::default();
        model.prime(&long_ctx).expect("prime 258");
        if model.profile.tokens > 2 || model.window(&long_ctx).chars().count() != 129 {
            hyst_ok = false;
        }
        println!(
            "{}: hysteresis context window reuses KV cache incrementally past 64 & 256 chars",
            if hyst_ok { "PASS" } else { "FAIL" }
        );
        if !hyst_ok {
            failed += 1;
        }
    }

    // 11. 768-cell arena handles 256-char context + full 240-node tree + generate() + plain().
    {
        let mut ctx256 = String::new();
        for i in 0..256 {
            ctx256.push_str(&cps[i % cps.len()]);
        }
        let six_texts = &texts[..6];
        model.prime(&ctx256).expect("prime 256");
        let sc = model.score(&ctx256, typed, six_texts).expect("score 256");
        let gen256 = model.generate(&ctx256, typed, 4, 8).expect("gen 256");
        let pl256 = model.plain(&ctx256, &short_).expect("plain 256");
        let deep_ok = model.session().max_cells() == 768
            && sc.len() == 6
            && sc[0].is_finite()
            && sc[5].is_finite()
            && !gen256.is_empty()
            && pl256.len() == short_.len()
            && pl256[0].is_finite();
        println!(
            "{}: 768-cell arena handles 256-char ctx + 240-node tree + generate() + plain()",
            if deep_ok { "PASS" } else { "FAIL" }
        );
        if !deep_ok {
            failed += 1;
        }
    }

    process::exit(if failed != 0 { 1 } else { 0 });
}
