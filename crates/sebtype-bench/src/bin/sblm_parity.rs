//! SebType zero-dependency inference runtime (`sebtype-lm`): parity CLI for Python-vs-Rust verification.
//! Port of `engines/sebtype-lm/rt/sblm_parity.cpp`. Apache-2.0, SebType.
//!
//! Modes:
//!   sblm-parity --logits MODEL.sblm OUT_BIN [THREADS]
//!       Reads token ID lines from stdin; runs batched prefill AND sequential decode;
//!       writes float32 logits [T, V] for each line sequentially to OUT_BIN and prints batch-vs-seq max diff.
//!   sblm-parity --tree MODEL.sblm
//!       Reads "PREFIX_IDS | BRANCH1_IDS | BRANCH2_IDS | ..." on stdin; evaluates as a shared KV-tree
//!       and compares every node against independent sequential decode.
//!   sblm-parity --tokenize MODEL.sblm [--bos]
//!       Reads UTF-8 lines on stdin; prints space-separated token IDs.
//!   sblm-parity --zh-score MODEL.sblm [THREADS]
//!       Reads "CTX\tTYPED\tCAND1|CAND2|..." lines; prints tab-separated score() logProbs.
//!   sblm-parity --zh-plain MODEL.sblm [THREADS]
//!       Reads "CTX\tCAND1|CAND2|..." lines; prints tab-separated plain() logProbs.
//!   sblm-parity --zh-gen MODEL.sblm WIDTH MAXCHARS [THREADS]
//!       Reads "CTX\tTYPED" lines; prints "TEXT:LOGPROB\t..." from generate().
//!   sblm-parity --zh-next MODEL.sblm N [THREADS]
//!       Reads "CTX" lines; prints "TEXT:LOGPROB\t..." from next_words().

use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufWriter, Write};
use std::process;
use std::sync::Arc;

use sebtype_lm::{BatchItem, Model, Session, ZhLm};

fn parse_ids(s: &str) -> Vec<i32> {
    s.split_whitespace()
        .filter_map(|w| w.parse::<i32>().ok())
        .collect()
}

fn split_pipe(s: &str) -> Vec<String> {
    s.split('|').map(String::from).collect()
}

fn mode_logits(model_path: &str, out_path: &str, threads: usize) -> i32 {
    let Some(model) = Model::from_file(model_path, 0, 0) else {
        eprintln!("Failed to open {model_path}");
        return 1;
    };
    let model = Arc::new(model);
    let v = model.tokenizer().vocab_size();
    let mut sess_batch = Session::new(Arc::clone(&model), threads.max(1), false, 512, None);
    let mut sess_seq = Session::new(Arc::clone(&model), 1, false, 512, None);

    let file = match File::create(out_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Failed to open output {out_path}: {e}");
            return 1;
        }
    };
    let mut out = BufWriter::new(file);

    let mut max_batch_vs_seq_diff = 0.0f32;
    let mut n_lines = 0usize;
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            return 1;
        };
        let ids = parse_ids(&line);
        if ids.is_empty() {
            continue;
        }
        n_lines += 1;

        // 1. Batched prefill
        sess_batch.reset();
        let mut batch = Vec::with_capacity(ids.len());
        let mut parent = -1i32;
        for &t in &ids {
            let c = sess_batch.alloc_cell(t, parent);
            batch.push(BatchItem {
                cell: c,
                need_logits: true,
            });
            parent = c;
        }
        let mut logits_batch = Vec::new();
        if sess_batch.eval_batch(&batch, &mut logits_batch) != ids.len() as i32 {
            eprintln!("eval_batch failed");
            return 1;
        }

        // 2. Sequential 1-token-at-a-time decode
        sess_seq.reset();
        parent = -1;
        let mut l = Vec::new();
        for (i, &t) in ids.iter().enumerate() {
            let c = sess_seq.alloc_cell(t, parent);
            let item = [BatchItem {
                cell: c,
                need_logits: true,
            }];
            if sess_seq.eval_batch(&item, &mut l) != 1 {
                return 1;
            }
            let lb = &logits_batch[i * v..(i + 1) * v];
            for j in 0..v {
                max_batch_vs_seq_diff = max_batch_vs_seq_diff.max((lb[j] - l[j]).abs());
            }
            parent = c;
        }

        for &val in &logits_batch {
            if out.write_all(&val.to_ne_bytes()).is_err() {
                eprintln!("Failed to write output {out_path}");
                return 1;
            }
        }
    }
    if out.flush().is_err() {
        eprintln!("Failed to flush output {out_path}");
        return 1;
    }
    println!(
        "backend={} lines={} max_batch_vs_seq_diff={:.6e}",
        sess_batch.kernels().name(),
        n_lines,
        max_batch_vs_seq_diff
    );
    0
}

fn mode_tree(model_path: &str) -> i32 {
    let Some(model) = Model::from_file(model_path, 0, 0) else {
        return 1;
    };
    let model = Arc::new(model);
    let v = model.tokenizer().vocab_size();
    let mut tree = Session::new(Arc::clone(&model), 2, false, 512, None);
    let mut seq = Session::new(Arc::clone(&model), 1, false, 512, None);

    let mut max_diff = 0.0f32;
    let mut total_nodes = 0usize;
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            return 1;
        };
        if line.is_empty() {
            continue;
        }
        let parts = split_pipe(&line);
        if parts.len() < 2 {
            continue;
        }
        let prefix = parse_ids(&parts[0]);
        if prefix.is_empty() {
            continue;
        }

        tree.reset();
        let mut p_batch = Vec::with_capacity(prefix.len());
        let mut p_cell = -1i32;
        for &t in &prefix {
            p_cell = tree.alloc_cell(t, p_cell);
            p_batch.push(BatchItem {
                cell: p_cell,
                need_logits: false,
            });
        }
        let mut dummy = Vec::new();
        if tree.eval_batch(&p_batch, &mut dummy) != 0 {
            return 1;
        }

        let mut branches = Vec::new();
        let mut b_batch = Vec::new();
        let mut b_node_idx = Vec::new();
        for part in &parts[1..] {
            let br = parse_ids(part);
            let mut idxs = Vec::with_capacity(br.len());
            let mut cur = p_cell;
            for &t in &br {
                cur = tree.alloc_cell(t, cur);
                idxs.push(b_batch.len());
                b_batch.push(BatchItem {
                    cell: cur,
                    need_logits: true,
                });
            }
            branches.push(br);
            b_node_idx.push(idxs);
        }
        let mut tree_logits = Vec::new();
        if tree.eval_batch(&b_batch, &mut tree_logits) != b_batch.len() as i32 {
            return 1;
        }

        // Compare every branch node against fresh sequential evaluation
        let mut l = Vec::new();
        for (bi, br) in branches.iter().enumerate() {
            let mut full = Vec::with_capacity(prefix.len() + br.len());
            full.extend_from_slice(&prefix);
            full.extend_from_slice(br);
            seq.reset();
            let mut c = -1i32;
            for (i, &tok) in full.iter().enumerate() {
                c = seq.alloc_cell(tok, c);
                let in_branch = i >= prefix.len();
                let item = [BatchItem {
                    cell: c,
                    need_logits: in_branch,
                }];
                if seq.eval_batch(&item, &mut l) < 0 {
                    return 1;
                }
                if in_branch {
                    let slot = b_node_idx[bi][i - prefix.len()];
                    let tl = &tree_logits[slot * v..(slot + 1) * v];
                    for j in 0..v {
                        max_diff = max_diff.max((tl[j] - l[j]).abs());
                    }
                    total_nodes += 1;
                }
            }
        }
    }
    println!("tree_nodes={total_nodes} max_tree_vs_seq_diff={max_diff:.6e}");
    if max_diff < 1e-4 { 0 } else { 1 }
}

fn mode_tokenize(model_path: &str, add_bos: bool) -> i32 {
    let Some(model) = Model::from_file(model_path, 0, 0) else {
        return 1;
    };
    let tok = model.tokenizer();
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            return 1;
        };
        let ids = tok.encode(&line, add_bos);
        for (i, id) in ids.iter().enumerate() {
            if i > 0 {
                print!(" ");
            }
            print!("{id}");
        }
        println!();
    }
    0
}

fn mode_zh_score(model_path: &str, threads: usize) -> i32 {
    let mut model = match ZhLm::open(model_path, threads.max(1), false, 0, 0) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Failed to open {model_path}: {e}");
            return 1;
        }
    };
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            return 1;
        };
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let (Some(ctx), Some(typed), Some(cands_str)) = (parts.next(), parts.next(), parts.next())
        else {
            return 2;
        };
        let cands = split_pipe(cands_str);
        let Ok(sc) = model.score(ctx, typed, &cands) else {
            return 1;
        };
        for (i, v) in sc.iter().enumerate() {
            if i > 0 {
                print!("\t");
            }
            print!("{v:.6}");
        }
        println!();
    }
    0
}

fn mode_zh_plain(model_path: &str, threads: usize) -> i32 {
    let mut model = match ZhLm::open(model_path, threads.max(1), false, 0, 0) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Failed to open {model_path}: {e}");
            return 1;
        }
    };
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            return 1;
        };
        if line.is_empty() {
            continue;
        }
        let Some((ctx, cands_str)) = line.split_once('\t') else {
            return 2;
        };
        let cands = split_pipe(cands_str);
        let Ok(sc) = model.plain(ctx, &cands) else {
            return 1;
        };
        for (i, v) in sc.iter().enumerate() {
            if i > 0 {
                print!("\t");
            }
            print!("{v:.6}");
        }
        println!();
    }
    0
}

fn mode_zh_gen(model_path: &str, width: usize, max_chars: usize, threads: usize) -> i32 {
    let mut model = match ZhLm::open(model_path, threads.max(1), false, 0, 0) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Failed to open {model_path}: {e}");
            return 1;
        }
    };
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            return 1;
        };
        if line.is_empty() {
            continue;
        }
        let Some((ctx, typed)) = line.split_once('\t') else {
            return 2;
        };
        let Ok(out) = model.generate(ctx, typed, width, max_chars) else {
            return 1;
        };
        for (i, item) in out.iter().enumerate() {
            if i > 0 {
                print!("\t");
            }
            print!("{}:{:.6}", item.text, item.log_prob);
        }
        println!();
    }
    0
}

fn mode_zh_next(model_path: &str, n: usize, threads: usize) -> i32 {
    let mut model = match ZhLm::open(model_path, threads.max(1), false, 0, 0) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Failed to open {model_path}: {e}");
            return 1;
        }
    };
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            return 1;
        };
        let Ok(out) = model.next_words(&line, n) else {
            return 1;
        };
        for (i, item) in out.iter().enumerate() {
            if i > 0 {
                print!("\t");
            }
            print!("{}:{:.6}", item.text, item.log_prob);
        }
        println!();
    }
    0
}

fn parse_usize(arg: Option<&String>, default: usize) -> usize {
    arg.and_then(|s| s.parse::<usize>().ok()).unwrap_or(default)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!(
            "usage: sblm-parity (--logits|--tree|--tokenize|--zh-score|--zh-plain|--zh-gen|--zh-next) MODEL ..."
        );
        process::exit(2);
    }
    let mode = args[1].as_str();
    let model_path = args[2].as_str();
    let code = match mode {
        "--logits" if args.len() >= 4 => {
            mode_logits(model_path, &args[3], parse_usize(args.get(4), 1))
        }
        "--tree" => mode_tree(model_path),
        "--tokenize" => {
            let add_bos = args.get(3).is_some_and(|s| s == "--bos");
            mode_tokenize(model_path, add_bos)
        }
        "--zh-score" => mode_zh_score(model_path, parse_usize(args.get(3), 1)),
        "--zh-plain" => mode_zh_plain(model_path, parse_usize(args.get(3), 1)),
        "--zh-gen" if args.len() >= 5 => mode_zh_gen(
            model_path,
            parse_usize(args.get(3), 2),
            parse_usize(args.get(4), 4),
            parse_usize(args.get(5), 1),
        ),
        "--zh-next" if args.len() >= 4 => mode_zh_next(
            model_path,
            parse_usize(args.get(3), 4),
            parse_usize(args.get(4), 1),
        ),
        _ => {
            eprintln!("Unknown mode or missing args: {mode}");
            2
        }
    };
    process::exit(code);
}
