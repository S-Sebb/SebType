//! Background LM worker thread loop and rank-dump completion for [`super::Chinese`].

use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::atomic::Ordering as AtomicOrdering;
use std::sync::{Arc, Mutex};
use std::thread;

use sebtype_core::trace::TraceSection;
use sebtype_core::{Candidate, Engine};
use sebtype_lm::zh_lm::{ZhLm, MAX_LETTERS};

use super::readings::{normalize_jqxy_v, Readings};
use super::rerank::rank_job;
use super::types::{
    max_typos_for_len, whole_input, ChineseRankDump, DumpFixCandidate, Item, Job, Shared,
    WorkerConfig, NEXT_WORDS_COUNT,
};
use crate::dict::PinyinDict;

pub(super) fn make_own<F: Fn(&str) -> String>(text: &str, traditional: bool, s2t: &F) -> Item {
    Item {
        candidate: Candidate::new(if traditional {
            s2t(text)
        } else {
            text.to_owned()
        }),
        rime: None,
        simplified: text.to_owned(),
        misread: false,
        after_page1: false,
        deferred: false,
        page_end: false,
        exact_split: false,
        code: String::new(),
    }
}

pub(super) fn normalize_worker_context<F: Fn(&str) -> String>(raw: &str, t2s: &F) -> String {
    if raw.is_ascii() {
        raw.to_owned()
    } else {
        t2s(raw)
    }
}

pub(super) fn model_letters_for_input(input: &str) -> String {
    normalize_jqxy_v(input)
        .chars()
        .filter(|&c| c != '\'')
        .collect()
}

pub(super) fn worker_loop(
    rime: Arc<Mutex<Box<dyn Engine>>>,
    dict: Option<Arc<PinyinDict>>,
    shared: Arc<Shared>,
    mut cfg: WorkerConfig,
    ready: Option<Box<dyn Fn() + Send>>,
) {
    #[cfg(target_os = "android")]
    {
        extern "C" {
            fn setpriority(which: i32, who: u32, prio: i32) -> i32;
        }
        const PRIO_PROCESS: i32 = 0;
        // SAFETY: `setpriority(PRIO_PROCESS, 0, 0)` requests normal `nice = 0` scheduling
        // priority for the calling worker thread on Android without accessing memory, so LM
        // threads share CPU fairly rather than yielding behind background apps while remaining
        // below UI (-10) and SebTypeEngine (-4).
        unsafe {
            let _ = setpriority(PRIO_PROCESS, 0, 0);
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
    let mut readings = Readings::new(&cfg.readings, Arc::clone(&rime), dict);

    let mut model: Option<ZhLm> = None;
    {
        let _trace = TraceSection::new(c"SebType zh load");
        let loaded = if let Some(shared_model) = cfg.shared_model.take() {
            Some(ZhLm::from_model(shared_model, cfg.threads, cfg.polling))
        } else if !cfg.model.is_empty() {
            Some(ZhLm::open(
                &cfg.model,
                cfg.threads,
                cfg.polling,
                cfg.model_offset,
                cfg.model_length,
            ))
        } else {
            None
        };
        if let Some(res) = loaded {
            match res {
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

        let context = normalize_worker_context(&job.context, &t2s);
        let mut dump = (job.dump && !job.input.is_empty()).then(ChineseRankDump::default);
        let mut plain_cache: HashMap<String, f32> = HashMap::new();
        let raw_letters: String = job.input.chars().filter(|&c| c != '\'').collect();
        let norm_syls: Vec<String> = job.syllables.iter().map(|s| normalize_jqxy_v(s)).collect();
        let canon_syls = if job.nine_key {
            Vec::new()
        } else {
            readings.canonicalize_swaps(&norm_syls, raw_letters.len())
        };
        let model_letters = if !canon_syls.is_empty() {
            canon_syls.concat()
        } else {
            model_letters_for_input(&job.input)
        };

        let has_dump = dump.is_some();
        let mut items: Vec<Item> = if job.input.is_empty() {
            let _trace = TraceSection::new(c"SebType zh next");
            match model.next_words(&context, NEXT_WORDS_COUNT + 4) {
                Ok(words) => {
                    let mut out: Vec<Item> = Vec::with_capacity(NEXT_WORDS_COUNT);
                    for w in words {
                        let w_chars = w.text.chars().count();
                        let item = make_own(&w.text, job.traditional, &s2t);
                        let dup_or_suffix = out.iter().any(|ex| {
                            let ex_chars = ex.simplified.chars().count();
                            ex.simplified == w.text
                                || ex.candidate.text == item.candidate.text
                                || (w_chars >= 2
                                    && ex.simplified.len() > w.text.len()
                                    && ex.simplified.ends_with(&w.text))
                                || (ex_chars >= 2
                                    && w.text.len() > ex.simplified.len()
                                    && w.text.ends_with(&ex.simplified))
                        });
                        if dup_or_suffix {
                            continue;
                        }
                        out.push(item);
                        if out.len() >= NEXT_WORDS_COUNT {
                            break;
                        }
                    }
                    out
                }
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
                has_dump.then_some(&mut plain_cache),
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
            &norm_syls
        } else {
            &canon_syls
        };
        if !learn_syls.is_empty() && learn_syls.iter().all(|s| readings.syllables.contains(s)) {
            let code = learn_syls.join(" ");
            for it in &mut items {
                if it.rime.is_none()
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
    let max_typos = max_typos_for_len(raw_letters.len());
    let can_cond_score = model_letters.len() <= MAX_LETTERS;
    if can_cond_score && cfg.dump_score_count > job.score_count {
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
    if let Some((first_fix, _, _, _)) = job.fixes.first() {
        if !first_fix.is_empty() && dump.fix.is_none() {
            let edits = readings.edits_with_limit(first_fix, &job.input, job.fuzzy_mask, max_typos);
            let mut fx = DumpFixCandidate {
                text: if job.traditional {
                    s2t(first_fix)
                } else {
                    first_fix.clone()
                },
                simplified: first_fix.clone(),
                edits,
                leaves_out: edits > max_typos,
                scored: false,
                cond: 0.0,
                plain: 0.0,
            };
            if edits <= max_typos {
                if can_cond_score {
                    fx.cond =
                        model.score(context, model_letters, std::slice::from_ref(first_fix))?[0];
                }
                fx.plain = model.plain(context, std::slice::from_ref(first_fix))?[0];
                fx.scored = true;
            }
            dump.fix = Some(fx);
        }
    }

    let mut need_plain: Vec<String> = Vec::new();
    let mut add_need = |s: &str| {
        if !plain_cache.contains_key(s) && !need_plain.iter().any(|x| x == s) {
            need_plain.push(s.to_owned());
        }
    };
    for r in dump.rime.iter().filter(|r| r.scored) {
        add_need(&r.simplified);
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
    for r in dump.rime.iter_mut().filter(|r| r.scored) {
        if let Some(&p) = plain_cache.get(&r.simplified) {
            r.plain = p;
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

#[cfg(test)]
mod tests {
    use super::{model_letters_for_input, normalize_worker_context};
    use std::cell::Cell;

    #[test]
    fn model_letters_normalizes_jqxy_v_before_stripping_apostrophes() {
        assert_eq!(model_letters_for_input("x'v"), "xv");
        assert_eq!(model_letters_for_input("j'v"), "jv");
        assert_eq!(model_letters_for_input("xv"), "xu");
        assert_eq!(model_letters_for_input("xvesheng"), "xuesheng");
        assert_eq!(model_letters_for_input("x'xvesheng"), "xxuesheng");
    }

    #[test]
    fn normalize_worker_context_skips_ascii_and_converts_non_ascii() {
        let calls = Cell::new(0usize);
        let t2s = |s: &str| {
            calls.set(calls.get() + 1);
            s.replace('灣', "湾")
                .replace('電', "电")
                .replace('腦', "脑")
        };

        assert_eq!(normalize_worker_context("", &t2s), "");
        assert_eq!(
            normalize_worker_context("hello, world! 123", &t2s),
            "hello, world! 123"
        );
        assert_eq!(calls.get(), 0, "t2s should be skipped for empty/ASCII text");

        assert_eq!(normalize_worker_context("台灣的電腦", &t2s), "台湾的电脑");
        assert_eq!(calls.get(), 1);

        let simplified = "台湾的电脑，好用！😊";
        assert_eq!(normalize_worker_context(simplified, &t2s), simplified);
        assert_eq!(calls.get(), 2);
    }
}
