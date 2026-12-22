//! Direct SebType English decoder + `EnglishLm` driver (`english-sebtype`, #231, #789, #870),
//! supporting `SEBTYPE_LM_DUMP=FILE` for `tools/english-lm/{dev.sh,tune.py,parity.py}`.
//! Port of `android/test/english/src/sebtype.cpp`. Apache-2.0, SebType.
//!
//!   english-sebtype SET.tsv OUT.tsv LAYOUT DICT MODEL

use std::env;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process;

use sebtype_bench::english::{run_english_harness, EnglishStack, Item, Output};
use sebtype_bench::read_layout;
use sebtype_english::{normalized_score, suggest_en_dict, utf8_decode, EnDict, ProximityMap, MAX_RESULTS};
use sebtype_lm::{decide, ranked_words, scored_limit, Candidate as LmCandidate, EnglishLm, PieceScores};

struct SebTypeStack {
    dict: EnDict,
    prox: ProximityMap,
    model: EnglishLm,
    dump: Option<BufWriter<File>>,
}

impl SebTypeStack {
    fn new(layout_path: &str, dict_path: &str, model_path: &str) -> Result<Self, String> {
        let model = EnglishLm::open(model_path, 1, false, 0, 0)?;
        let mut dict = EnDict::default();
        if !dict.open_file(dict_path, 0, 0) {
            return Err(format!("can't open English dictionary {dict_path}"));
        }
        let lay = read_layout(Path::new(layout_path))
            .map_err(|e| format!("can't read {layout_path}: {e}"))?;
        let mut prox = ProximityMap::default();
        prox.set_layout(&lay);
        let dump = if let Ok(path) = env::var("SEBTYPE_LM_DUMP") {
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .map_err(|e| format!("can't open SEBTYPE_LM_DUMP {path}: {e}"))?;
            Some(BufWriter::new(f))
        } else {
            None
        };
        Ok(Self {
            dict,
            prox,
            model,
            dump,
        })
    }
}

fn join_ids(tokens: &[i32]) -> String {
    let mut s = String::new();
    for (i, t) in tokens.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&t.to_string());
    }
    s
}

impl EnglishStack for SebTypeStack {
    fn run(&mut self, item: &Item) -> Result<Output, String> {
        if item.typed.is_empty() {
            let mut out = Output::default();
            for w in self.model.next_words(&item.context, 3)? {
                out.strip.push(w.word);
            }
            return Ok(out);
        }
        let typed_cps = utf8_decode(&item.typed);
        let results = suggest_en_dict(
            &self.dict,
            &self.prox,
            &typed_cps,
            &item.xs,
            &item.ys,
            MAX_RESULTS,
            None,
        );
        let mut candidates = Vec::with_capacity(results.len());
        let mut typed_is_word = false;
        for w in &results {
            if w.word == item.typed {
                typed_is_word = true;
            }
            candidates.push(LmCandidate::new(
                w.word.clone(),
                normalized_score(&typed_cps, &w.word, w.score),
            ));
        }
        let limit = scored_limit(&item.context);
        let words = ranked_words(&item.typed, &candidates, limit);
        let mut as_typed = Vec::new();
        let mut pieces = PieceScores::default();
        let mut typed_end: f32 = 0.0;
        let log_probs = self.model.score(
            &item.context,
            &item.typed,
            &words,
            typed_is_word,
            Some(&mut as_typed),
            false,
            Some(&mut typed_end),
            Some(&mut pieces),
        )?;
        if let Some(ref mut w) = self.dump {
            let _ = write!(
                w,
                "{}\t{}\t{}\t{}\t{}",
                item.context,
                item.typed,
                if typed_is_word { 1 } else { 0 },
                typed_end,
                join_ids(&pieces.prompt)
            );
            for (i, word) in words.iter().enumerate() {
                let mut decoder: f32 = 0.0;
                for c in &candidates {
                    if &c.word == word {
                        decoder = decoder.max(c.decoder_score);
                    }
                }
                let _ = write!(
                    w,
                    "\t{word}\t{decoder}\t{}\t{}\t{}\t{}",
                    log_probs[i],
                    as_typed[i],
                    pieces.log_probs[i],
                    join_ids(&pieces.pieces[i])
                );
            }
            let _ = writeln!(w);
            let _ = w.flush();
        }
        let ranked = decide(
            &item.typed,
            &candidates,
            typed_is_word,
            &log_probs,
            false,
            &as_typed,
            typed_end,
            limit,
        );
        Ok(Output {
            strip: ranked.strip,
            committed: ranked.committed,
        })
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let rc = run_english_harness(&args, |stack_args| {
        if stack_args.len() != 3 {
            return Err("sebtype stack: LAYOUT DICT MODEL".to_owned());
        }
        Ok(Box::new(SebTypeStack::new(
            &stack_args[0],
            &stack_args[1],
            &stack_args[2],
        )?))
    });
    process::exit(rc);
}
