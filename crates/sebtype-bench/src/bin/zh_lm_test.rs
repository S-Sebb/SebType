//! `ZhLm` runtime self-checks (bench.sh runs them before the sets): multi-batch tree parity,
//! `TREE_MAX` overflow, `plain()` cache safety beside `score()`, cancel/backspace determinism
//! (#769), and same-prefix cross-keystroke guess reuse (#769). Apache-2.0, SebType.
//!
//!   zh_lm_test MODEL.sblm

use std::env;
use std::process;

use sebtype_lm::ZhLm;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        eprintln!("usage: zh_lm_test MODEL.sblm");
        process::exit(2);
    }
    let mut model = ZhLm::open(&args[1], 1, true, 0, 0).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(1);
    });

    // Six texts of 40 characters, each starting with another one: 240 tree nodes (over the 256
    // tokens of a batch with the example's).
    let chars = "我们今天下午去公园散步然后一起吃晚饭看电影聊天说话回家休息睡觉明早起床上班工作学习读书写字跑步游泳唱歌跳舞画画";
    let cps: Vec<String> = chars.chars().map(|c| c.to_string()).collect();
    let mut texts: Vec<String> = Vec::with_capacity(7);
    for t in 0..6 {
        let mut text = String::new();
        for c in 0..40 {
            text.push_str(&cps[(t + c) % cps.len()]);
        }
        texts.push(text);
    }
    let context = "今天天气很好";
    let typed = "women";
    model.prime(context).expect("prime");
    let together = model.score(context, typed, &texts).expect("score together");
    let mut failed = 0usize;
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
            failed += 1;
        }
    }
    println!(
        "{}: a tree of {} nodes scores as its texts alone",
        if failed != 0 { "FAIL" } else { "PASS" },
        texts.len() * 40
    );

    // A seventh text doesn't fit: it scores -inf, the others as before.
    let mut reversed = String::new();
    for c in (0..40).rev() {
        reversed.push_str(&cps[c % cps.len()]);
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

    // plain() after score() decodes aside, keeping score()'s example in the cache (#502).
    let short_: Vec<String> = vec!["我们".into(), "我门".into(), "握们去".into()];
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

    // Shorter prefix after a longer cached example (cancel / backspace, #769).
    let zoulai_cands: Vec<String> = vec!["走来".into()];
    model.prime("").expect("prime empty");
    let fresh_score = model
        .score("", "zoulai", &zoulai_cands)
        .expect("fresh score");
    let fresh_gen = model.generate("", "zoulai", 3, 6).expect("fresh gen");
    let _ = model
        .score("", "zoulaizhe", &["走来这".into(), "走来着".into()])
        .expect("long score");
    let _ = model.generate("", "zoulaizhe", 3, 9).expect("long gen");
    let after_score = model
        .score("", "zoulai", &zoulai_cands)
        .expect("after score");
    let after_gen = model.generate("", "zoulai", 3, 6).expect("after gen");
    let mut cancel_det =
        fresh_score.len() == after_score.len() && fresh_gen.len() == after_gen.len();
    for i in 0..fresh_score.len() {
        if !cancel_det {
            break;
        }
        cancel_det &= (fresh_score[i] - after_score[i]).abs() < 1e-4;
    }
    for i in 0..fresh_gen.len() {
        if !cancel_det {
            break;
        }
        cancel_det &= fresh_gen[i].text == after_gen[i].text
            && (fresh_gen[i].log_prob - after_gen[i].log_prob).abs() < 1e-4;
    }
    if !cancel_det {
        eprint!("shorter prefix after longer cached example drifted:\n  fresh:");
        for g in &fresh_gen {
            eprint!(" {}={:.4}", g.text, g.log_prob);
        }
        eprint!("\n  after:");
        for g in &after_gen {
            eprint!(" {}={:.4}", g.text, g.log_prob);
        }
        eprintln!();
    }
    println!(
        "{}: shorter prefix after longer cached example stays deterministic",
        if cancel_det { "PASS" } else { "FAIL" }
    );
    if !cancel_det {
        failed += 1;
    }

    // Same-prefix score() keeps mGuesses intact so the extending keystroke still batches them (#769).
    model.prime("").expect("prime");
    let _ = model
        .score("", "zoulai", &zoulai_cands)
        .expect("cache prefix");
    model.profile.tokens = 0;
    let _ = model.score("", "zoulaiz", &zoulai_cands).expect("no guess");
    let cached_no_guess_tokens = model.profile.tokens as u64;

    model.prime("").expect("prime");
    let _ = model.score("", "zoulai", &zoulai_cands).expect("score");
    let _ = model.generate("", "zoulai", 3, 6).expect("gen");
    let _ = model
        .score("", "zoulai", &["走开".into()])
        .expect("fix rescore");
    model.profile.tokens = 0;
    let _ = model.score("", "zoulaiz", &zoulai_cands).expect("with fix");
    let extended_with_fix_tokens = model.profile.tokens as u64;

    model.prime("").expect("prime");
    let _ = model.score("", "zoulai", &zoulai_cands).expect("score");
    let _ = model.generate("", "zoulai", 3, 6).expect("gen");
    model.profile.tokens = 0;
    let _ = model.score("", "zoulaiz", &zoulai_cands).expect("direct");
    let extended_direct_tokens = model.profile.tokens as u64;

    let keeps_guesses = extended_with_fix_tokens == extended_direct_tokens
        && extended_with_fix_tokens > cached_no_guess_tokens;
    if !keeps_guesses {
        eprintln!(
            "same-prefix score lost mGuesses reuse: with_fix={extended_with_fix_tokens} direct={extended_direct_tokens} no_guess={cached_no_guess_tokens}"
        );
    }
    println!(
        "{}: same-prefix score keeps cross-keystroke guess reuse",
        if keeps_guesses { "PASS" } else { "FAIL" }
    );
    if !keeps_guesses {
        failed += 1;
    }

    process::exit(if failed != 0 { 1 } else { 0 });
}
