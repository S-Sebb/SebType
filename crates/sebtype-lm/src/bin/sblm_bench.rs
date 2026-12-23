//! sblm-bench: realistic sebtype-zh-keys + raw M=24 tree / M=6 nextWords benchmark for Rust `sebtype-lm`.
//! Reports p50 / p95 latencies across 1T/2T/4T and RSS breakdown (`VmRSS` / `RssAnon` / `RssFile`).
//! Apache-2.0, SebType.
//!
//!   sblm-bench MODEL.sblm [THREADS_CSV=1,2,4 [ROUNDS=3]]

use std::env;
#[cfg(any(target_os = "linux", target_os = "android"))]
use std::fs;
use std::process;
use std::sync::Arc;
use std::time::Instant;

use sebtype_lm::zh_lm::{Profile, PROFILE_NAMES, PROFILE_STEPS};
use sebtype_lm::{BatchItem, Model, Session, ZhLm};

#[derive(Default)]
struct MemStats {
    vm_rss_mb: f64,
    rss_anon_mb: f64,
    rss_file_mb: f64,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn read_proc_mem() -> MemStats {
    let mut m = MemStats::default();
    if let Ok(content) = fs::read_to_string("/proc/self/status") {
        let parse_kb = |line: &str| -> f64 {
            line.split(':')
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|num| num.parse::<f64>().ok())
                .unwrap_or(0.0)
                / 1024.0
        };
        for line in content.lines() {
            if line.starts_with("VmRSS:") {
                m.vm_rss_mb = parse_kb(line);
            } else if line.starts_with("RssAnon:") {
                m.rss_anon_mb = parse_kb(line);
            } else if line.starts_with("RssFile:") {
                m.rss_file_mb = parse_kb(line);
            }
        }
    }
    m
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn read_proc_mem() -> MemStats {
    MemStats::default()
}

fn percentile(mut v: Vec<f64>, p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let idx = ((p * ((v.len() - 1) as f64) + 0.5) as usize).min(v.len() - 1);
    v[idx]
}

fn bench_raw_workload(model: Arc<Model>, threads: usize, iters: usize) {
    let mut sess = Session::new(model.clone(), threads, false, 512, None);
    let tok = model.tokenizer();
    let v = tok.vocab_size();
    let bos = tok.bos_id().max(0);

    // Prefill a realistic 32-token context + <T> + 6 letters + <S> = 40 prefix cells
    let mut root = -1i32;
    let mut p_batch = Vec::with_capacity(40);
    for i in 0..40usize {
        let t = if i == 0 {
            bos
        } else {
            (7 + (i * 13) % (v.saturating_sub(8)).max(1)) as i32
        };
        root = sess.alloc_cell(t, root);
        p_batch.push(BatchItem {
            cell: root,
            need_logits: false,
        });
    }
    let mut logits = Vec::new();
    sess.eval_batch(&p_batch, &mut logits);

    let run_tree_batch =
        |sess: &mut Session, logits: &mut Vec<f32>, m: usize, need_logits: bool| {
            let mut cells = Vec::with_capacity(m);
            let mut items = Vec::with_capacity(m);
            let branch_root = root;
            for i in 0..m {
                let parent = if m >= 12 && (i % 4) != 0 {
                    cells[i - 1]
                } else {
                    branch_root
                };
                let t = (8 + (i * 37) % (v.saturating_sub(9)).max(1)) as i32;
                let c = sess.alloc_cell(t, parent);
                cells.push(c);
                items.push(BatchItem {
                    cell: c,
                    need_logits,
                });
            }
            sess.eval_batch(&items, logits);
            sess.free_cells(&cells);
        };

    // Warmup
    run_tree_batch(&mut sess, &mut logits, 24, true);
    run_tree_batch(&mut sess, &mut logits, 6, true);

    let mut m24_times = Vec::with_capacity(iters);
    let mut m6_times = Vec::with_capacity(iters);
    let mut full_key_times = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        run_tree_batch(&mut sess, &mut logits, 24, true);
        m24_times.push(t0.elapsed().as_secs_f64() * 1e3);

        let t1 = Instant::now();
        run_tree_batch(&mut sess, &mut logits, 6, true);
        m6_times.push(t1.elapsed().as_secs_f64() * 1e3);

        let t2 = Instant::now();
        run_tree_batch(&mut sess, &mut logits, 1, false);
        run_tree_batch(&mut sess, &mut logits, 24, true);
        for _ in 0..3 {
            run_tree_batch(&mut sess, &mut logits, 2, true);
        }
        run_tree_batch(&mut sess, &mut logits, 10, true);
        full_key_times.push(t2.elapsed().as_secs_f64() * 1e3);
    }

    let mem = read_proc_mem();
    println!(
        "RAW  T={} [{}] | M=24 tree p50/p95: {:5.2} / {:5.2} ms | M=6 next p50/p95: {:5.2} / {:5.2} ms | \
         Composite key p50/p95: {:5.2} / {:5.2} ms | RSS {:.1} MB (Anon {:.1} MB, File {:.1} MB)",
        threads,
        sess.kernels().name(),
        percentile(m24_times.clone(), 0.5),
        percentile(m24_times, 0.95),
        percentile(m6_times.clone(), 0.5),
        percentile(m6_times, 0.95),
        percentile(full_key_times.clone(), 0.5),
        percentile(full_key_times, 0.95),
        mem.vm_rss_mb,
        mem.rss_anon_mb,
        mem.rss_file_mb,
    );
}

fn bench_zh_keys_workload(path: &str, threads: usize, rounds: usize) {
    let mut model = ZhLm::open(path, threads, false, 0, 0).expect("open ZhLm");
    struct Step<'a> {
        letters: &'a str,
        cands: &'a [&'a str],
        commit: Option<&'a str>,
    }
    let steps = [
        Step {
            letters: "n",
            cands: &["你", "那", "年", "能"],
            commit: None,
        },
        Step {
            letters: "ni",
            cands: &["你", "拟", "泥", "逆"],
            commit: None,
        },
        Step {
            letters: "nih",
            cands: &["你好", "你和", "你很", "你会"],
            commit: None,
        },
        Step {
            letters: "niha",
            cands: &["你好", "你哈", "你害", "你海"],
            commit: None,
        },
        Step {
            letters: "nihao",
            cands: &["你好", "尼豪", "拟好", "你号"],
            commit: Some("你好"),
        },
        Step {
            letters: "w",
            cands: &["我", "为", "无", "王"],
            commit: None,
        },
        Step {
            letters: "wo",
            cands: &["我", "握", "窝", "卧"],
            commit: None,
        },
        Step {
            letters: "wom",
            cands: &["我们", "我妈", "我买", "我没"],
            commit: None,
        },
        Step {
            letters: "wome",
            cands: &["我们", "我没", "我妹", "我美"],
            commit: None,
        },
        Step {
            letters: "women",
            cands: &["我们", "我门", "沃门", "卧门"],
            commit: Some("我们"),
        },
        Step {
            letters: "j",
            cands: &["就", "家", "进", "经"],
            commit: None,
        },
        Step {
            letters: "ji",
            cands: &["几", "机", "及", "记"],
            commit: None,
        },
        Step {
            letters: "jin",
            cands: &["今", "进", "金", "近"],
            commit: None,
        },
        Step {
            letters: "jint",
            cands: &["今天", "金条", "镜头", "进退"],
            commit: None,
        },
        Step {
            letters: "jinti",
            cands: &["今天", "金体", "晶体", "禁体"],
            commit: None,
        },
        Step {
            letters: "jintia",
            cands: &["今天", "金条", "紧贴", "进退"],
            commit: None,
        },
        Step {
            letters: "jintian",
            cands: &["今天", "金田", "津贴", "近天"],
            commit: None,
        },
        Step {
            letters: "jintiant",
            cands: &["今天天", "今天他", "今天太", "今天同"],
            commit: None,
        },
        Step {
            letters: "jintiantian",
            cands: &["今天天气", "今天天天", "今天甜点", "今天天坛"],
            commit: None,
        },
        Step {
            letters: "jintiantianq",
            cands: &["今天天气", "今天天晴", "今天天启", "今天天桥"],
            commit: None,
        },
        Step {
            letters: "jintiantianqi",
            cands: &["今天天气", "今天天晴", "今天天启", "今天天齐"],
            commit: None,
        },
        Step {
            letters: "jintiantianqih",
            cands: &["今天天气好", "今天天气很", "今天天气还", "今天天气和"],
            commit: None,
        },
        Step {
            letters: "jintiantianqihen",
            cands: &["今天天气很", "今天天气很好", "今天天气狠", "今天天气恨"],
            commit: None,
        },
        Step {
            letters: "jintiantianqihenhao",
            cands: &[
                "今天天气很好",
                "今天天气真好",
                "今天天气狠好",
                "今天天气很豪",
            ],
            commit: Some("今天天气很好"),
        },
        Step {
            letters: "r",
            cands: &["人", "日", "如", "然"],
            commit: None,
        },
        Step {
            letters: "ra",
            cands: &["然", "让", "热", "人"],
            commit: None,
        },
        Step {
            letters: "ran",
            cands: &["然", "染", "燃", "髯"],
            commit: None,
        },
        Step {
            letters: "ranh",
            cands: &["然后", "燃耗", "染黑", "染红"],
            commit: None,
        },
        Step {
            letters: "ranho",
            cands: &["然后", "燃耗", "染红", "染猴"],
            commit: None,
        },
        Step {
            letters: "ranhou",
            cands: &["然后", "燃后", "染后", "髯后"],
            commit: Some("然后"),
        },
        Step {
            letters: "z",
            cands: &["在", "中", "这", "做"],
            commit: None,
        },
        Step {
            letters: "zh",
            cands: &["这", "中", "知", "真"],
            commit: None,
        },
        Step {
            letters: "zho",
            cands: &["中", "周", "重", "种"],
            commit: None,
        },
        Step {
            letters: "zhon",
            cands: &["中", "重", "种", "终"],
            commit: None,
        },
        Step {
            letters: "zhong",
            cands: &["中", "重", "种", "终"],
            commit: None,
        },
        Step {
            letters: "zhongg",
            cands: &["中国", "中共", "中观", "中港"],
            commit: None,
        },
        Step {
            letters: "zhonggu",
            cands: &["中国", "中古", "中谷", "中固"],
            commit: None,
        },
        Step {
            letters: "zhongguo",
            cands: &["中国", "中果", "中过", "忠国"],
            commit: Some("中国"),
        },
    ];

    let mut rank_ms = Vec::new();
    let mut next_ms = Vec::new();
    let mut total_profile = Profile::default();
    let accum_profile = |dst: &mut Profile, src: &Profile| {
        for i in 0..PROFILE_STEPS {
            dst.us[i] += src.us[i];
        }
        dst.decodes += src.decodes;
        dst.tokens += src.tokens;
    };
    for _ in 0..rounds {
        let mut context = String::new();
        model.profile = Default::default();
        let t0 = Instant::now();
        let _ = model.next_words(&context, 5).expect("next_words");
        next_ms.push(t0.elapsed().as_secs_f64() * 1e3);
        accum_profile(&mut total_profile, &model.profile);

        for st in &steps {
            let cands: Vec<String> = st.cands.iter().map(|s| (*s).to_string()).collect();
            model.profile = Default::default();
            let t0 = Instant::now();
            let _ = model.score(&context, st.letters, &cands).expect("score");
            let own = model
                .generate(&context, st.letters, 2, st.letters.len())
                .expect("generate");
            let mut best: Vec<String> = own.into_iter().map(|g| g.text).collect();
            best.extend(cands.iter().cloned());
            best.truncate(3);
            let _ = model.plain(&context, &best).expect("plain");
            rank_ms.push(t0.elapsed().as_secs_f64() * 1e3);
            accum_profile(&mut total_profile, &model.profile);

            if let Some(commit_text) = st.commit {
                context.push_str(commit_text);
                model.profile = Default::default();
                let t0 = Instant::now();
                let _ = model.next_words(&context, 5).expect("next_words");
                next_ms.push(t0.elapsed().as_secs_f64() * 1e3);
                accum_profile(&mut total_profile, &model.profile);
            }
        }
    }

    let mem = read_proc_mem();
    println!(
        "KEYS T={} [{}] | rank p50/p95: {:5.2} / {:5.2} ms ({}) | next p50/p95: {:5.2} / {:5.2} ms ({}) | \
         RSS {:.1} MB (Anon {:.1} MB, File {:.1} MB)",
        threads,
        model.session().kernels().name(),
        percentile(rank_ms.clone(), 0.5),
        percentile(rank_ms.clone(), 0.95),
        rank_ms.len(),
        percentile(next_ms.clone(), 0.5),
        percentile(next_ms.clone(), 0.95),
        next_ms.len(),
        mem.vm_rss_mb,
        mem.rss_anon_mb,
        mem.rss_file_mb,
    );
    let mut parts = Vec::with_capacity(PROFILE_STEPS);
    for (name, &us) in PROFILE_NAMES.iter().zip(&total_profile.us) {
        parts.push(format!("{name}={:.2}ms", us / 1e3));
    }
    println!(
        "     profile: {} | decodes={} tokens={}",
        parts.join(" "),
        total_profile.decodes,
        total_profile.tokens,
    );
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: sblm-bench MODEL.sblm [THREADS_CSV=1,2,4 [ROUNDS=3]]");
        process::exit(2);
    }
    let path = &args[1];
    let threads_csv = args.get(2).map(String::as_str).unwrap_or("1,2,4");
    let rounds: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(3);

    let mut thread_list: Vec<usize> = threads_csv
        .split(',')
        .filter_map(|t| t.trim().parse::<usize>().ok())
        .filter(|&t| t > 0)
        .collect();
    if thread_list.is_empty() {
        thread_list = vec![1, 2, 4];
    }

    let run_zh_keys;
    {
        let Some(model) = Model::from_file(path, 0, 0) else {
            eprintln!("Failed to open {path}");
            process::exit(1);
        };
        let model = Arc::new(model);
        let h = *model.header();
        run_zh_keys = model.tokenizer().tok_t_id() >= 0 && model.tokenizer().tok_b_id() >= 0;
        let after_load = read_proc_mem();
        println!("=== sebtype-lm (Rust) Benchmark ({path}) ===");
        println!(
            "Shape: {}L d={} ffn={} H={} KV={} V={} conv={} ngram={}x{} | Load RSS: {:.1} MB (Anon {:.1} MB, File {:.1} MB)",
            h.n_layers,
            h.d_model,
            h.ffn_dim,
            h.n_heads,
            h.n_kv_heads,
            h.vocab_size,
            h.conv_kernel,
            h.ngram_buckets,
            h.ngram_dim,
            after_load.vm_rss_mb,
            after_load.rss_anon_mb,
            after_load.rss_file_mb,
        );
        for &t in &thread_list {
            bench_raw_workload(Arc::clone(&model), t, (rounds * 4).max(5));
        }
    }

    if run_zh_keys {
        for &t in &thread_list {
            bench_zh_keys_workload(path, t, rounds);
        }
    }
}
