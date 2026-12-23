//! Japanese evaluation scorer (#565).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::difflib::SequenceMatcher;
use crate::py_compat::{find_repo_root, py_float, py_repr, py_round, py_round_i64, JsonOut};

pub const STACKS: &[(&str, &str)] = &[
    ("mozc-pc", "Mozc (PC: romaji + Space)"),
    ("mozc-touch", "Mozc (Touch: mixed + zero-query)"),
    ("ja-dict", "SebType's 日本語 (ja.dict PC)"),
    ("ja-dict-touch", "SebType's 日本語 (ja.dict Touch)"),
    ("ja-pc", "SebType's 日本語 (PC: core + LM)"),
    ("ja-touch", "SebType's 日本語 (Touch: core + LM)"),
    ("ja-core", "SebType's 日本語 (core/)"),
    ("ref", "Reference 日本語 (default branch)"),
];

pub const PAGE_SIZE: i64 = 6;
const LATENCY_REL_TOL: f64 = 0.25;
const LATENCY_FLOOR_MS: f64 = 0.05;

pub const BAR_POINTS: f64 = 2.0;
pub const BAR_TIME: f64 = 1.25;
pub const BAR_PC_SETS: &[&str] = &[
    "sent-chat",
    "sent-news",
    "long-chat",
    "long-news",
    "katakana-loanword",
    "proper-nouns",
    "hiragana-stay",
    "romaji-variants",
    "typo",
    "mozc-words",
];
pub const BAR_PREDICT_SETS: &[&str] = &["predict-chat", "predict-news"];
pub const BAR_REF_EXTRA_SETS: &[&str] = &["ctx-long-span", "ctx-multiturn", "ctx-disambig"];

pub fn ja_dir() -> PathBuf {
    find_repo_root().join("android/test/japanese-lm")
}

fn pct(n: usize, d: usize) -> f64 {
    if d == 0 {
        0.0
    } else {
        py_round(100.0 * n as f64 / d as f64, 1)
    }
}

pub fn levenshtein(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    let mut ac: Vec<char> = a.chars().collect();
    let mut bc: Vec<char> = b.chars().collect();
    if ac.is_empty() {
        return bc.len();
    }
    if bc.is_empty() {
        return ac.len();
    }
    if ac.len() < bc.len() {
        std::mem::swap(&mut ac, &mut bc);
    }
    let mut prev: Vec<usize> = (0..=bc.len()).collect();
    for (i, &ca) in ac.iter().enumerate() {
        let mut curr = vec![0usize; bc.len() + 1];
        curr[0] = i + 1;
        for (j, &cb) in bc.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        prev = curr;
    }
    *prev.last().unwrap()
}

pub fn morphemes_right(target: &str, morphemes: &[&str], top1: &str) -> usize {
    let t_chars: Vec<char> = target.chars().collect();
    let p_chars: Vec<char> = top1.chars().collect();
    let matcher = SequenceMatcher::new(&t_chars, &p_chars);
    let blocks: Vec<(usize, usize)> = matcher
        .get_matching_blocks()
        .into_iter()
        .filter(|b| b.size > 0)
        .map(|b| (b.a, b.a + b.size))
        .collect();
    let mut right = 0usize;
    let mut at = 0usize;
    for &m in morphemes {
        let len = m.chars().count();
        let end = at + len;
        if len > 0 && blocks.iter().any(|&(lo, hi)| lo <= at && end <= hi) {
            right += 1;
        }
        at = end;
    }
    right
}

fn percentile(xs: &[f64], p: f64) -> Option<f64> {
    if xs.is_empty() {
        return None;
    }
    let mut s = xs.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let idx = (s.len() - 1).min((s.len() as f64 * p) as usize);
    Some(py_round(s[idx] / 1000.0, 2))
}

fn latency_pair(xs: &[f64]) -> JsonOut {
    if xs.is_empty() {
        JsonOut::Null
    } else {
        JsonOut::Arr(vec![
            JsonOut::Float(percentile(xs, 0.5).unwrap()),
            JsonOut::Float(percentile(xs, 0.95).unwrap()),
        ])
    }
}

type KeysMetrics = (Vec<f64>, Vec<f64>, Vec<f64>, i64);

fn parse_keys_file(path: &Path) -> Result<KeysMetrics, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut keys = Vec::new();
    let mut converts = Vec::new();
    let mut nxts = Vec::new();
    let mut rss = 0i64;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(tag), Some(val), None) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        match tag {
            "key" => {
                if let Ok(v) = val.parse::<f64>() {
                    keys.push(v);
                }
            }
            "convert" => {
                if let Ok(v) = val.parse::<f64>() {
                    converts.push(v);
                }
            }
            "next" => {
                if let Ok(v) = val.parse::<f64>() {
                    nxts.push(v);
                }
            }
            "rss_kb" => {
                if let Ok(v) = val.parse::<i64>() {
                    rss = rss.max(v);
                }
            }
            _ => {}
        }
    }
    Ok((keys, converts, nxts, rss))
}

fn glob_stack_tsvs(dir: &Path, stack: &str) -> Vec<PathBuf> {
    let prefix = format!("{}.", stack);
    let mut files = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                if fname.starts_with(&prefix)
                    && fname.ends_with(".tsv")
                    && fname.len() > prefix.len() + 4
                {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    files
}

fn glob_any_stack_tsvs(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            if let Some(fname) = entry.file_name().to_str() {
                if let Some(stem) = fname.strip_suffix(".tsv") {
                    if stem.contains('.') {
                        names.push(fname.to_owned());
                    }
                }
            }
        }
    }
    names.sort();
    names
}

fn read_tsv_lines(path: &Path) -> Result<Vec<Vec<String>>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l.split('\t').map(ToOwned::to_owned).collect())
        .collect())
}

pub fn summarise(out: &Path, sets: Option<&Path>) -> Result<JsonOut, String> {
    let default_sets = ja_dir().join("sets");
    let sets_dir = sets.unwrap_or(&default_sets);
    let mut summary = JsonOut::obj();

    for &(stack, _) in STACKS {
        let files = glob_stack_tsvs(out, stack);
        if files.is_empty() {
            continue;
        }
        let mut s_obj = JsonOut::obj();
        let mut keys: Vec<f64> = Vec::new();
        let mut converts: Vec<f64> = Vec::new();
        let mut nxts: Vec<f64> = Vec::new();
        let mut rss: i64 = 0;

        for f in files {
            let fname = f.file_name().and_then(|x| x.to_str()).unwrap();
            let stem = fname.strip_suffix(".tsv").unwrap();
            let name = stem.split_once('.').unwrap().1;
            let kind = name.strip_prefix("dev-").unwrap_or(name);

            let items = read_tsv_lines(&sets_dir.join(format!("{}.tsv", name)))?;
            let rows = read_tsv_lines(&f)?;
            if rows.len() != items.len() {
                return Err(format!(
                    "{}: {} of {} items",
                    f.display(),
                    rows.len(),
                    items.len()
                ));
            }
            let all_ranks: Vec<i64> = rows
                .iter()
                .map(|r| r[0].parse::<i64>().unwrap_or(-1))
                .collect();

            let mut turn_pairs: Vec<(usize, i64)> = Vec::new();
            let mut ent_pairs: Vec<(usize, i64)> = Vec::new();
            let mut ent_cold_ranks: Vec<i64> = Vec::new();
            let mut ent_learned_ok = 0usize;
            let mut ent_cold_non1_n = 0usize;
            let mut fg_ok = 0usize;
            let mut fg_n = 0usize;
            let mut fg_changed_n = 0usize;
            let mut fg_reverted_ok = 0usize;
            let mut setup_fail_sessions: HashSet<String> = HashSet::new();

            let scored_indices: Vec<(usize, i64)>;
            let skipped: usize;

            if kind == "ctx-multiturn" {
                let mut cold_rank: HashMap<String, i64> = HashMap::new();
                let mut ent_rank: HashMap<String, i64> = HashMap::new();
                for (idx, (it, &rk)) in items.iter().zip(&all_ranks).enumerate() {
                    let note = it.get(3).map(String::as_str).unwrap_or("");
                    let mut act = "verify";
                    let mut sid = "";
                    let mut send = true;
                    for tok in note.split(';') {
                        if let Some(v) = tok.strip_prefix("s=") {
                            sid = v;
                        } else if let Some(v) = tok.strip_prefix("send=") {
                            send = v != "0";
                        } else if let Some(v) = tok.strip_prefix("action=") {
                            act = v;
                        }
                    }
                    if rk == -2 {
                        let key = if sid.is_empty() {
                            format!("row_{}", setup_fail_sessions.len())
                        } else {
                            sid.to_owned()
                        };
                        setup_fail_sessions.insert(key);
                        continue;
                    }
                    if act == "turn_commit" && !send {
                        cold_rank.insert(sid.to_owned(), rk);
                    } else if act == "verify_turn" {
                        turn_pairs.push((idx, rk));
                    } else if act == "verify_entity" {
                        ent_pairs.push((idx, rk));
                        ent_rank.insert(sid.to_owned(), rk);
                        if let Some(&cr) = cold_rank.get(sid) {
                            ent_cold_ranks.push(cr);
                            if cr != 0 {
                                ent_cold_non1_n += 1;
                                if rk == 0 {
                                    ent_learned_ok += 1;
                                }
                            }
                        }
                    } else if act == "forget" {
                        fg_n += 1;
                        if let Some(&cr) = cold_rank.get(sid) {
                            let reverted = rk == cr;
                            if reverted {
                                fg_ok += 1;
                            }
                            if cr != 0 && ent_rank.get(sid).copied() == Some(0) {
                                fg_changed_n += 1;
                                if reverted {
                                    fg_reverted_ok += 1;
                                }
                            }
                        } else if rk != 0 {
                            fg_ok += 1;
                        }
                    }
                }
                let mut v = Vec::with_capacity(turn_pairs.len() + ent_pairs.len());
                v.extend_from_slice(&turn_pairs);
                v.extend_from_slice(&ent_pairs);
                scored_indices = v;
                skipped = setup_fail_sessions.len();
            } else {
                scored_indices = all_ranks
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, &rk)| if rk != -2 { Some((idx, rk)) } else { None })
                    .collect();
                skipped = rows.len() - scored_indices.len();
            }

            let n = scored_indices.len();
            let mut edits = 0usize;
            let mut chars = 0usize;
            for &(idx, _) in &scored_indices {
                let tgt = items[idx][2].as_str();
                let top1 = rows[idx]
                    .get(3)
                    .filter(|s| !s.is_empty())
                    .and_then(|s| s.split('|').next())
                    .unwrap_or("");
                edits += levenshtein(tgt, top1);
                chars += tgt.chars().count();
            }

            let mut m = JsonOut::obj();
            m.push(("items".to_owned(), JsonOut::Int(rows.len() as i64)));
            m.push((
                "top1".to_owned(),
                JsonOut::Float(pct(
                    scored_indices.iter().filter(|&&(_, r)| r == 0).count(),
                    n,
                )),
            ));
            m.push((
                "top3".to_owned(),
                JsonOut::Float(pct(
                    scored_indices
                        .iter()
                        .filter(|&&(_, r)| (0..3).contains(&r))
                        .count(),
                    n,
                )),
            ));
            m.push((
                "page1".to_owned(),
                JsonOut::Float(pct(
                    scored_indices
                        .iter()
                        .filter(|&&(_, r)| (0..PAGE_SIZE).contains(&r))
                        .count(),
                    n,
                )),
            ));
            m.push((
                "cer".to_owned(),
                JsonOut::Float(if chars > 0 {
                    py_round(100.0 * edits as f64 / chars as f64, 2)
                } else {
                    0.0
                }),
            ));

            if kind == "ctx-multiturn" {
                let tr: Vec<i64> = turn_pairs.iter().map(|&(_, r)| r).collect();
                let er: Vec<i64> = ent_pairs.iter().map(|&(_, r)| r).collect();
                m.push(("verify_items".to_owned(), JsonOut::Int(n as i64)));
                m.push((
                    "multiturn_metrics".to_owned(),
                    JsonOut::Obj(vec![
                        (
                            "setup_failures".to_owned(),
                            JsonOut::Int(setup_fail_sessions.len() as i64),
                        ),
                        ("turn_n".to_owned(), JsonOut::Int(tr.len() as i64)),
                        (
                            "turn_top1".to_owned(),
                            JsonOut::Float(pct(tr.iter().filter(|&&x| x == 0).count(), tr.len())),
                        ),
                        (
                            "turn_top3".to_owned(),
                            JsonOut::Float(pct(
                                tr.iter().filter(|&&x| (0..3).contains(&x)).count(),
                                tr.len(),
                            )),
                        ),
                        ("entity_n".to_owned(), JsonOut::Int(er.len() as i64)),
                        (
                            "entity_top1".to_owned(),
                            JsonOut::Float(pct(er.iter().filter(|&&x| x == 0).count(), er.len())),
                        ),
                        (
                            "entity_top3".to_owned(),
                            JsonOut::Float(pct(
                                er.iter().filter(|&&x| (0..3).contains(&x)).count(),
                                er.len(),
                            )),
                        ),
                        (
                            "entity_cold_top1".to_owned(),
                            JsonOut::Float(pct(
                                ent_cold_ranks.iter().filter(|&&x| x == 0).count(),
                                ent_cold_ranks.len(),
                            )),
                        ),
                        (
                            "entity_cold_non1_n".to_owned(),
                            JsonOut::Int(ent_cold_non1_n as i64),
                        ),
                        (
                            "entity_learned_top1".to_owned(),
                            JsonOut::Float(pct(ent_learned_ok, ent_cold_non1_n)),
                        ),
                        ("forget_n".to_owned(), JsonOut::Int(fg_n as i64)),
                        ("forget_clean".to_owned(), JsonOut::Float(pct(fg_ok, fg_n))),
                        (
                            "forget_changed_on_learn_n".to_owned(),
                            JsonOut::Int(fg_changed_n as i64),
                        ),
                        (
                            "forget_reverted_pct".to_owned(),
                            JsonOut::Float(pct(fg_reverted_ok, fg_changed_n)),
                        ),
                    ]),
                ));
            }
            if skipped > 0 {
                m.push(("skipped".to_owned(), JsonOut::Int(skipped as i64)));
            }

            if kind == "ctx-long-span" {
                let mut ctx_b: BTreeMap<String, Vec<i64>> = BTreeMap::new();
                for &(idx, rk) in &scored_indices {
                    let note = items[idx].get(3).map(String::as_str).unwrap_or("");
                    let bname = note
                        .split(';')
                        .find_map(|tok| tok.strip_prefix("bin="))
                        .unwrap_or("other");
                    ctx_b.entry(bname.to_owned()).or_default().push(rk);
                }
                if !ctx_b.is_empty() {
                    m.push((
                        "by_ctx_bin".to_owned(),
                        JsonOut::Obj(
                            ctx_b
                                .into_iter()
                                .map(|(k, v)| {
                                    (
                                        k,
                                        JsonOut::Obj(vec![
                                            ("n".to_owned(), JsonOut::Int(v.len() as i64)),
                                            (
                                                "top1".to_owned(),
                                                JsonOut::Float(pct(
                                                    v.iter().filter(|&&x| x == 0).count(),
                                                    v.len(),
                                                )),
                                            ),
                                            (
                                                "top3".to_owned(),
                                                JsonOut::Float(pct(
                                                    v.iter()
                                                        .filter(|&&x| (0..3).contains(&x))
                                                        .count(),
                                                    v.len(),
                                                )),
                                            ),
                                            (
                                                "page1".to_owned(),
                                                JsonOut::Float(pct(
                                                    v.iter()
                                                        .filter(|&&x| (0..PAGE_SIZE).contains(&x))
                                                        .count(),
                                                    v.len(),
                                                )),
                                            ),
                                        ]),
                                    )
                                })
                                .collect(),
                        ),
                    ));
                }
            }

            if kind == "ctx-disambig" {
                let mut tag_b: BTreeMap<String, Vec<i64>> = BTreeMap::new();
                for &(idx, rk) in &scored_indices {
                    let note = items[idx].get(3).map(String::as_str).unwrap_or("");
                    let tname = note
                        .split(';')
                        .find_map(|tok| tok.strip_prefix("tag="))
                        .unwrap_or("other");
                    tag_b.entry(tname.to_owned()).or_default().push(rk);
                }
                if !tag_b.is_empty() {
                    m.push((
                        "by_tag".to_owned(),
                        JsonOut::Obj(
                            tag_b
                                .into_iter()
                                .map(|(k, v)| {
                                    (
                                        k,
                                        JsonOut::Obj(vec![
                                            ("n".to_owned(), JsonOut::Int(v.len() as i64)),
                                            (
                                                "top1".to_owned(),
                                                JsonOut::Float(pct(
                                                    v.iter().filter(|&&x| x == 0).count(),
                                                    v.len(),
                                                )),
                                            ),
                                            (
                                                "top3".to_owned(),
                                                JsonOut::Float(pct(
                                                    v.iter()
                                                        .filter(|&&x| (0..3).contains(&x))
                                                        .count(),
                                                    v.len(),
                                                )),
                                            ),
                                            (
                                                "page1".to_owned(),
                                                JsonOut::Float(pct(
                                                    v.iter()
                                                        .filter(|&&x| (0..PAGE_SIZE).contains(&x))
                                                        .count(),
                                                    v.len(),
                                                )),
                                            ),
                                        ]),
                                    )
                                })
                                .collect(),
                        ),
                    ));
                }
            }

            if kind.starts_with("sent-") || kind.starts_with("long-") {
                let mut total_m = 0usize;
                let mut right_m = 0usize;
                let mut short = 0usize;
                for &(idx, _) in &scored_indices {
                    let it = &items[idx];
                    let top1 = rows[idx]
                        .get(3)
                        .filter(|s| !s.is_empty())
                        .and_then(|s| s.split('|').next())
                        .unwrap_or("");
                    if top1.chars().count() < it[2].chars().count() {
                        short += 1;
                    }
                    if let Some(mstr) = it.get(3).filter(|s| !s.is_empty()) {
                        let morphemes: Vec<&str> = mstr.split(' ').collect();
                        total_m += morphemes.len();
                        right_m += morphemes_right(&it[2], &morphemes, top1);
                    }
                }
                if total_m > 0 {
                    m.push((
                        "morpheme_acc".to_owned(),
                        JsonOut::Float(pct(right_m, total_m)),
                    ));
                }
                m.push(("short".to_owned(), JsonOut::Float(pct(short, n))));
            }

            if kind == "romaji-variants" || kind == "typo" {
                let mut kinds: BTreeMap<String, Vec<bool>> = BTreeMap::new();
                for &(idx, rk) in &scored_indices {
                    let k = items[idx]
                        .get(3)
                        .filter(|s| !s.is_empty())
                        .and_then(|s| s.split(':').next())
                        .unwrap_or("other");
                    kinds.entry(k.to_owned()).or_default().push(rk == 0);
                }
                m.push((
                    "top1_by_kind".to_owned(),
                    JsonOut::Obj(
                        kinds
                            .into_iter()
                            .map(|(k, v)| {
                                let ok = v.iter().filter(|&&b| b).count();
                                (k, JsonOut::Float(pct(ok, v.len())))
                            })
                            .collect(),
                    ),
                ));
            }

            let kf = out.join(format!("{}.keys", fname));
            if kf.is_file() {
                let (k_us, c_us, n_us, r_kb) = parse_keys_file(&kf)?;
                rss = rss.max(r_kb);
                if kind == "ctx-disambig" || kind == "next-ctx-multiturn" {
                    if !k_us.is_empty() {
                        m.push(("key_ms".to_owned(), latency_pair(&k_us)));
                    }
                    if !c_us.is_empty() {
                        m.push(("convert_ms".to_owned(), latency_pair(&c_us)));
                    }
                    if !n_us.is_empty() {
                        m.push(("next_ms".to_owned(), latency_pair(&n_us)));
                    }
                } else {
                    keys.extend_from_slice(&k_us);
                    converts.extend_from_slice(&c_us);
                    nxts.extend_from_slice(&n_us);
                }
            }
            s_obj.push((name.to_owned(), JsonOut::Obj(m)));
        }

        s_obj.push(("key_ms".to_owned(), latency_pair(&keys)));
        s_obj.push(("convert_ms".to_owned(), latency_pair(&converts)));
        s_obj.push(("next_ms".to_owned(), latency_pair(&nxts)));
        s_obj.push((
            "rss_mb".to_owned(),
            JsonOut::Int(py_round_i64(rss as f64 / 1024.0)),
        ));
        summary.push((stack.to_owned(), JsonOut::Obj(s_obj)));
    }
    Ok(JsonOut::Obj(summary))
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {}", path.display(), e))
}

fn latency_within_tol(x: Option<f64>, y: Option<f64>) -> bool {
    match (x, y) {
        (None, None) => true,
        (None, _) | (_, None) => false,
        (Some(x), Some(y)) => {
            if x == 0.0 && y == 0.0 {
                return true;
            }
            let limit = (LATENCY_REL_TOL * x.max(y)).max(LATENCY_FLOOR_MS);
            (x - y).abs() <= limit
        }
    }
}

pub fn compare(a: &Path, b: &Path) -> Result<(String, i32), String> {
    let da = a.parent().unwrap_or_else(|| Path::new("."));
    let db = b.parent().unwrap_or_else(|| Path::new("."));
    let sa = read_json(a)?;
    let sb = read_json(b)?;

    for (d, s) in [(da, &sa), (db, &sb)] {
        if let Some(obj) = s.as_object() {
            for (st, m) in obj {
                if let Some(m_obj) = m.as_object() {
                    for (name, v) in m_obj {
                        if let Some(v_obj) = v.as_object() {
                            let items =
                                v_obj.get("items").and_then(Value::as_u64).unwrap_or(0) as usize;
                            let f = d.join(format!("{}.{}.tsv", st, name));
                            let ok = f.exists()
                                && fs::read_to_string(&f)
                                    .map(|t| t.lines().count() == items)
                                    .unwrap_or(false);
                            if !ok {
                                return Ok((
                                    format!("{}: missing or not {} items\n", f.display(), items),
                                    1,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    let fa = glob_any_stack_tsvs(da);
    let fb = glob_any_stack_tsvs(db);
    if fa.is_empty() || fa != fb {
        return Ok(("the runs have different or no sets\n".to_owned(), 1));
    }

    let mut diff = Vec::new();
    for name in &fa {
        let ba = fs::read(da.join(name)).map_err(|e| e.to_string())?;
        let bb = fs::read(db.join(name)).map_err(|e| e.to_string())?;
        if ba != bb {
            let sa_t = String::from_utf8_lossy(&ba);
            let sb_t = String::from_utf8_lossy(&bb);
            let ra: Vec<&str> = sa_t.lines().collect();
            let rb: Vec<&str> = sb_t.lines().collect();
            let mut item_diffs = Vec::new();
            for (i, (x, y)) in ra.iter().zip(&rb).enumerate() {
                if x != y {
                    item_diffs.push(format!("{} item {}", name, i));
                }
            }
            if ra.len() != rb.len() {
                item_diffs.push(format!("{}: {} vs {} items", name, ra.len(), rb.len()));
            }
            if item_diffs.is_empty() {
                diff.push(format!("{}: raw bytes differ (e.g. line endings)", name));
            } else {
                diff.extend(item_diffs);
            }
        }
    }
    if !diff.is_empty() {
        let preview = diff[..diff.len().min(5)].join(", ");
        return Ok((
            format!(
                "{} items differ between the runs: {}\n",
                diff.len(),
                preview
            ),
            1,
        ));
    }

    if let Some(sa_obj) = sa.as_object() {
        for (st, st_a) in sa_obj {
            for metric in ["key_ms", "convert_ms", "next_ms"] {
                let va = st_a.get(metric).filter(|v| !v.is_null());
                let vb = sb
                    .get(st)
                    .and_then(|v| v.get(metric))
                    .filter(|v| !v.is_null());
                match (va, vb) {
                    (None, None) => continue,
                    (Some(a_arr), Some(b_arr)) => {
                        for (p, idx) in [("p50", 0usize), ("p95", 1)] {
                            let x = a_arr.get(idx).and_then(Value::as_f64);
                            let y = b_arr.get(idx).and_then(Value::as_f64);
                            if !latency_within_tol(x, y) {
                                return Ok((
                                    format!(
                                        "{}: {} {} {} vs {} ms\n",
                                        st,
                                        metric,
                                        p,
                                        x.map(py_float).unwrap_or_else(|| "None".to_owned()),
                                        y.map(py_float).unwrap_or_else(|| "None".to_owned())
                                    ),
                                    1,
                                ));
                            }
                        }
                    }
                    _ => {
                        return Ok((format!("{}: {} {:?} vs {:?}\n", st, metric, va, vb), 1));
                    }
                }
            }
        }
    }

    Ok((
        "every item's results equal (0 diffs), latencies p50 and p95 within 25 %\n".to_owned(),
        0,
    ))
}

fn vf(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn vi(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

pub fn table(a_path: &Path, b_path: &Path) -> Result<String, String> {
    let sa = read_json(a_path)?;
    let sb = read_json(b_path)?;
    let stack_labels: HashMap<&str, &str> = STACKS.iter().copied().collect();
    let stacks: Vec<&str> = STACKS
        .iter()
        .map(|&(s, _)| s)
        .filter(|&s| sa.get(s).is_some())
        .collect();
    if stacks.is_empty() {
        return Err("no known stacks in summary".to_owned());
    }
    let mut rows = Vec::new();
    let any_stack = |name: &str| -> Option<&str> {
        stacks.iter().copied().find(|&s| sa[s].get(name).is_some())
    };
    let cell = |s: &str, name: &str, f: &dyn Fn(&Value) -> String| -> String {
        sa[s].get(name).map(f).unwrap_or_else(|| "—".to_owned())
    };
    let fmt_lat = |s: &str, metric: &str| -> String {
        let va = sa[s].get(metric).and_then(Value::as_array);
        let vb = sb
            .get(s)
            .and_then(|v| v.get(metric))
            .and_then(Value::as_array);
        let Some(va) = va else {
            return "—".to_owned();
        };
        let r2 = match vb {
            Some(vb) => format!(
                " ({} / {})",
                py_float(vb[0].as_f64().unwrap_or(0.0)),
                py_float(vb[1].as_f64().unwrap_or(0.0))
            ),
            None => String::new(),
        };
        format!(
            "{} / {}{}",
            py_float(va[0].as_f64().unwrap_or(0.0)),
            py_float(va[1].as_f64().unwrap_or(0.0)),
            r2
        )
    };
    let mut push_row = |label: String, f: &dyn Fn(&str) -> String| {
        let cells: Vec<String> = stacks.iter().map(|&s| f(s)).collect();
        rows.push(format!("| {} | {} |", label, cells.join(" | ")));
    };

    for src in ["chat", "news"] {
        let name = format!("sent-{}", src);
        let Some(ref_s) = any_stack(&name) else {
            continue;
        };
        let n = vi(&sa[ref_s][&name], "items");
        push_row(
            format!("Sentence top-1 / top-3* / page-1* ({}, {})", src, n),
            &|s| {
                cell(s, &name, &|m| {
                    format!(
                        "{} / {} / {} %",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "top3")),
                        py_float(vf(m, "page1"))
                    )
                })
            },
        );
        push_row(format!("… morpheme acc / CER / short ({})", src), &|s| {
            cell(s, &name, &|m| {
                format!(
                    "{} % / {} % / {} %",
                    py_float(vf(m, "morpheme_acc")),
                    py_float(vf(m, "cer")),
                    py_float(vf(m, "short"))
                )
            })
        });
    }

    for src in ["chat", "news"] {
        let name = format!("long-{}", src);
        let Some(ref_s) = any_stack(&name) else {
            continue;
        };
        let n = vi(&sa[ref_s][&name], "items");
        push_row(
            format!(
                "Long sentence top-1 / morpheme acc / CER / short (25-55 chars, {}, {})",
                src, n
            ),
            &|s| {
                cell(s, &name, &|m| {
                    format!(
                        "{} % / {} % / {} % / {} %",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "morpheme_acc")),
                        py_float(vf(m, "cer")),
                        py_float(vf(m, "short"))
                    )
                })
            },
        );
    }

    for src in ["chat", "news"] {
        let name = format!("predict-{}", src);
        let Some(ref_s) = any_stack(&name) else {
            continue;
        };
        let n = vi(&sa[ref_s][&name], "items");
        push_row(
            format!(
                "Prefix prediction top-1 / top-3 / page-1 (2-5 mora, {}, {})",
                src, n
            ),
            &|s| {
                cell(s, &name, &|m| {
                    format!(
                        "{} / {} / {} %",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "top3")),
                        py_float(vf(m, "page1"))
                    )
                })
            },
        );
    }

    for src in ["chat", "news"] {
        let name = format!("next-{}", src);
        let Some(ref_s) = any_stack(&name) else {
            continue;
        };
        let n = vi(&sa[ref_s][&name], "items");
        push_row(
            format!(
                "Next word top-1 / top-3 / page-1† (zero-query, {}, {})",
                src, n
            ),
            &|s| {
                cell(s, &name, &|m| {
                    let sk = vi(m, "skipped");
                    let suf = if sk > 0 {
                        format!(" ({} skipped)", sk)
                    } else {
                        String::new()
                    };
                    format!(
                        "{} / {} / {} %{}",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "top3")),
                        py_float(vf(m, "page1")),
                        suf
                    )
                })
            },
        );
    }

    for (name, title) in [
        (
            "katakana-loanword",
            "Katakana loanwords top-1 / top-3 / page-1 / CER",
        ),
        ("proper-nouns", "Proper nouns top-1 / top-3 / page-1 / CER"),
        (
            "hiragana-stay",
            "Hiragana-stay top-1 / top-3 / page-1 / CER",
        ),
    ] {
        let Some(ref_s) = any_stack(name) else {
            continue;
        };
        let n = vi(&sa[ref_s][name], "items");
        push_row(format!("{} ({})", title, n), &|s| {
            cell(s, name, &|m| {
                format!(
                    "{} / {} / {} % ({} %)",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3")),
                    py_float(vf(m, "page1")),
                    py_float(vf(m, "cer"))
                )
            })
        });
    }

    for (name, title) in [
        ("romaji-variants", "Romaji variants top-1 / top-3 / page-1"),
        ("typo", "Typo correction top-1 / top-3 / page-1"),
    ] {
        let Some(ref_s) = any_stack(name) else {
            continue;
        };
        let n = vi(&sa[ref_s][name], "items");
        push_row(format!("{} ({})", title, n), &|s| {
            cell(s, name, &|m| {
                format!(
                    "{} / {} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3")),
                    py_float(vf(m, "page1"))
                )
            })
        });
        if let Some(obj) = sa[ref_s][name]
            .get("top1_by_kind")
            .and_then(Value::as_object)
        {
            for k in obj.keys() {
                push_row(format!("… top-1, {}", k), &|s| {
                    cell(s, name, &|m| {
                        format!("{} %", py_float(vf(&m["top1_by_kind"], k)))
                    })
                });
            }
        }
    }

    if let Some(ref_mw) = any_stack("mozc-words") {
        let n = vi(&sa[ref_mw]["mozc-words"], "items");
        push_row(
            format!("Mozc sanity words top-1 / top-3 / page-1 ({})", n),
            &|s| {
                cell(s, "mozc-words", &|m| {
                    format!(
                        "{} / {} / {} %",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "top3")),
                        py_float(vf(m, "page1"))
                    )
                })
            },
        );
    }

    if let Some(ref_cl) = any_stack("ctx-long-span") {
        let n = vi(&sa[ref_cl]["ctx-long-span"], "items");
        push_row(
            format!("Long-context span top-1 / top-3 / page-1 / CER ({})", n),
            &|s| {
                cell(s, "ctx-long-span", &|m| {
                    format!(
                        "{} / {} / {} % ({} %)",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "top3")),
                        py_float(vf(m, "page1")),
                        py_float(vf(m, "cer"))
                    )
                })
            },
        );
        if let Some(obj) = sa[ref_cl]["ctx-long-span"]
            .get("by_ctx_bin")
            .and_then(Value::as_object)
        {
            for (bk, bv) in obj {
                let nb = vi(bv, "n");
                push_row(
                    format!("… `ctx-long-span` [{} chars] top-1 / top-3 ({})", bk, nb),
                    &|s| {
                        cell(s, "ctx-long-span", &|m| {
                            if let Some(bm) = m.get("by_ctx_bin").and_then(|x| x.get(bk)) {
                                format!(
                                    "{} / {} %",
                                    py_float(vf(bm, "top1")),
                                    py_float(vf(bm, "top3"))
                                )
                            } else {
                                "—".to_owned()
                            }
                        })
                    },
                );
            }
        }
    }

    if let Some(ref_mt) = any_stack("ctx-multiturn") {
        let mm0 = sa[ref_mt]["ctx-multiturn"].get("multiturn_metrics");
        let tn = mm0.map(|x| vi(x, "turn_n")).unwrap_or(0);
        let en = mm0.map(|x| vi(x, "entity_n")).unwrap_or(0);
        let fn_ = mm0.map(|x| vi(x, "forget_n")).unwrap_or(0);
        push_row(
            format!(
                "Multi-turn sessions: turn / entity (learned vs cold) / forget ({}/{}/{})",
                tn, en, fn_
            ),
            &|s| {
                cell(s, "ctx-multiturn", &|m| {
                    if let Some(mm) = m.get("multiturn_metrics") {
                        let sf = vi(mm, "setup_failures");
                        let suffix = if sf != 0 {
                            format!(" [FAIL:{}]", sf)
                        } else {
                            String::new()
                        };
                        format!(
                            "{} / {} (+{} on non-#1 vs cold {}) / {} %{}",
                            py_float(vf(mm, "turn_top1")),
                            py_float(vf(mm, "entity_top1")),
                            py_float(vf(mm, "entity_learned_top1")),
                            py_float(vf(mm, "entity_cold_top1")),
                            py_float(vf(mm, "forget_clean")),
                            suffix
                        )
                    } else {
                        format!(
                            "{} / {} %",
                            py_float(vf(m, "top1")),
                            py_float(vf(m, "top3"))
                        )
                    }
                })
            },
        );
    }

    if let Some(ref_cd) = any_stack("ctx-disambig") {
        let n = vi(&sa[ref_cd]["ctx-disambig"], "items");
        push_row(
            format!(
                "Context disambiguation top-1 / top-3 / page-1 / CER ({})",
                n
            ),
            &|s| {
                cell(s, "ctx-disambig", &|m| {
                    format!(
                        "{} / {} / {} % ({} %)",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "top3")),
                        py_float(vf(m, "page1")),
                        py_float(vf(m, "cer"))
                    )
                })
            },
        );
        if let Some(obj) = sa[ref_cd]["ctx-disambig"]
            .get("by_tag")
            .and_then(Value::as_object)
        {
            for (tk, tv) in obj {
                let nt = vi(tv, "n");
                push_row(
                    format!("… `ctx-disambig` [{}] top-1 / top-3 ({})", tk, nt),
                    &|s| {
                        cell(s, "ctx-disambig", &|m| {
                            if let Some(tm) = m.get("by_tag").and_then(|x| x.get(tk)) {
                                format!(
                                    "{} / {} %",
                                    py_float(vf(tm, "top1")),
                                    py_float(vf(tm, "top3"))
                                )
                            } else {
                                "—".to_owned()
                            }
                        })
                    },
                );
            }
        }
    }

    if let Some(ref_ncm) = any_stack("next-ctx-multiturn") {
        let n = vi(&sa[ref_ncm]["next-ctx-multiturn"], "items");
        push_row(
            format!(
                "Multi-turn next word top-1 / top-3 / page-1† (zero-query, {})",
                n
            ),
            &|s| {
                cell(s, "next-ctx-multiturn", &|m| {
                    let sk = vi(m, "skipped");
                    let suf = if sk > 0 {
                        format!(" ({} skipped)", sk)
                    } else {
                        String::new()
                    };
                    format!(
                        "{} / {} / {} %{}",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "top3")),
                        py_float(vf(m, "page1")),
                        suf
                    )
                })
            },
        );
    }

    push_row(
        "Per key, ms p50 / p95 (run 2 in brackets)".to_owned(),
        &|s| fmt_lat(s, "key_ms"),
    );
    push_row(
        "Space convert, ms p50 / p95 (run 2 in brackets)".to_owned(),
        &|s| fmt_lat(s, "convert_ms"),
    );
    push_row(
        "Zero-query next-word, ms p50 / p95 (run 2 in brackets)".to_owned(),
        &|s| fmt_lat(s, "next_ms"),
    );
    push_row("Peak RSS (VmHWM)".to_owned(), &|s| {
        format!("{} MB", vi(&sa[s], "rss_mb"))
    });

    let head = format!(
        "| Measure (set, items) | {} |",
        stacks
            .iter()
            .map(|s| stack_labels[s])
            .collect::<Vec<_>>()
            .join(" | ")
    );
    let note = "\n*In PC mode, multi-segment top-3 / page-1 alternatives vary only the focused first segment.\n\
        †Zero-query next-word is informational (excluded from `--bar` accuracy gating): touch Mozc commits \
        only the single preceding morpheme via romaji + candidate selection (rows whose committed text does \
        not match the intended morpheme are skipped rather than scored with wrong history).";
    let mut all = Vec::with_capacity(rows.len() + 2);
    all.push(head);
    all.push(format!("|---|{}", "---|".repeat(stacks.len())));
    all.extend(rows);
    Ok(format!("{}{}\n", all.join("\n"), note))
}

#[allow(clippy::too_many_arguments)]
fn gate_sets(
    ours: &Value,
    cand: &str,
    ref_stack: &Value,
    ref_name: &str,
    set_names: &[&str],
    slack: f64,
    checks: &mut Vec<(String, f64, f64, f64)>,
    out: &mut String,
) -> bool {
    let mut ok = true;
    for &name in set_names {
        if ref_stack.get(name).is_none() {
            let _ = writeln!(out, "FAIL {} missing from {}", name, ref_name);
            ok = false;
            continue;
        }
        if ours.get(name).is_none() {
            let _ = writeln!(out, "FAIL {} missing from {}", name, cand);
            ok = false;
            continue;
        }
        for k in ["top1", "top3"] {
            checks.push((
                format!("{} {} >= {} - {}", name, k, ref_name, py_float(slack)),
                vf(&ours[name], k),
                py_round(vf(&ref_stack[name], k) - slack, 2).max(0.0),
                1.0,
            ));
        }
    }
    ok
}

fn gate_latency(
    ours: &Value,
    cand: &str,
    ref_stack: &Value,
    ref_name: &str,
    metric: &str,
    checks: &mut Vec<(String, f64, f64, f64)>,
    out: &mut String,
) -> bool {
    let ours_v = ours.get(metric).and_then(Value::as_array);
    let base_v = ref_stack.get(metric).and_then(Value::as_array);
    let Some(base_arr) = base_v else {
        let _ = writeln!(out, "FAIL {} missing or zero in {}", metric, ref_name);
        return false;
    };
    let base_p95 = base_arr.get(1).and_then(Value::as_f64).unwrap_or(0.0);
    if base_p95 <= 0.0 {
        let _ = writeln!(out, "FAIL {} missing or zero in {}", metric, ref_name);
        return false;
    }
    let Some(ours_arr) = ours_v else {
        let _ = writeln!(out, "FAIL {} missing from {}", metric, cand);
        return false;
    };
    let ours_p95 = ours_arr.get(1).and_then(Value::as_f64).unwrap_or(0.0);
    let limit = py_round(base_p95 * BAR_TIME, 2).max(py_round(base_p95 + LATENCY_FLOOR_MS, 2));
    checks.push((
        format!("{} p95 <= {} x {}", metric, ref_name, py_float(BAR_TIME)),
        ours_p95,
        limit,
        -1.0,
    ));
    true
}

pub fn bar(
    path: &Path,
    cand_arg: Option<&str>,
    base_arg: Option<&str>,
    baseline: Option<&Path>,
) -> Result<(String, bool), String> {
    let mut summary = read_json(path)?;
    if let Some(bp) = baseline {
        let base_summary = read_json(bp)?;
        if let (Some(dst), Some(src)) = (summary.as_object_mut(), base_summary.as_object()) {
            for (k, v) in src {
                dst.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
    }
    let cand = cand_arg.unwrap_or("ja-core");
    let mut out = String::new();

    let Some(ours) = summary.get(cand) else {
        let _ = writeln!(
            out,
            "FAIL bar: candidate stack {} missing from summary",
            py_repr(cand)
        );
        return Ok((out, false));
    };
    if let Some(b) = base_arg {
        if summary.get(b).is_none() {
            let _ = writeln!(
                out,
                "FAIL bar: baseline stack {} missing from summary",
                py_repr(b)
            );
            return Ok((out, false));
        }
        if cand == b {
            let _ = writeln!(
                out,
                "FAIL bar: candidate and baseline stack must be distinct (both {})",
                py_repr(cand)
            );
            return Ok((out, false));
        }
    }

    let has_pc = summary.get("mozc-pc").is_some() && cand != "mozc-pc";
    let has_touch = summary.get("mozc-touch").is_some() && cand != "mozc-touch";
    let has_ref = summary.get("ref").is_some() && cand != "ref";

    if base_arg.is_none() && !(has_pc || has_touch || has_ref) {
        out.push_str("FAIL bar: no baseline stack (mozc-pc, mozc-touch, or ref) in summary\n");
        return Ok((out, false));
    }

    let ours_has_convert = ours.get("convert_ms").is_some_and(|v| !v.is_null());
    let protocol = if base_arg == Some("mozc-touch") {
        "touch"
    } else if base_arg == Some("mozc-pc") {
        "pc"
    } else if !ours_has_convert && has_touch {
        "touch"
    } else if has_pc && has_touch {
        "combined"
    } else if has_pc {
        "pc"
    } else if has_touch || !ours_has_convert {
        "touch"
    } else {
        "pc"
    };

    let mut ok = true;
    let mut checks: Vec<(String, f64, f64, f64)> = Vec::new();

    if matches!(base_arg, None | Some("mozc-pc")) && matches!(protocol, "pc" | "combined") {
        if !has_pc {
            out.push_str("FAIL bar: mozc-pc missing from summary\n");
            return Ok((out, false));
        }
        let mpc = &summary["mozc-pc"];
        ok &= gate_sets(
            ours,
            cand,
            mpc,
            "mozc-pc",
            BAR_PC_SETS,
            0.0,
            &mut checks,
            &mut out,
        );
        ok &= gate_latency(ours, cand, mpc, "mozc-pc", "key_ms", &mut checks, &mut out);
        ok &= gate_latency(
            ours,
            cand,
            mpc,
            "mozc-pc",
            "convert_ms",
            &mut checks,
            &mut out,
        );
    }

    if matches!(base_arg, None | Some("mozc-touch")) && matches!(protocol, "touch" | "combined") {
        if !has_touch {
            out.push_str("FAIL bar: mozc-touch missing from summary\n");
            return Ok((out, false));
        }
        let mt = &summary["mozc-touch"];
        let mut touch_sets: Vec<&str> = Vec::new();
        if protocol == "touch" {
            touch_sets.extend_from_slice(BAR_PC_SETS);
        }
        touch_sets.extend_from_slice(BAR_PREDICT_SETS);
        ok &= gate_sets(
            ours,
            cand,
            mt,
            "mozc-touch",
            &touch_sets,
            0.0,
            &mut checks,
            &mut out,
        );
        if protocol == "touch" {
            ok &= gate_latency(
                ours,
                cand,
                mt,
                "mozc-touch",
                "key_ms",
                &mut checks,
                &mut out,
            );
        }
        ok &= gate_latency(
            ours,
            cand,
            mt,
            "mozc-touch",
            "next_ms",
            &mut checks,
            &mut out,
        );
    }

    if has_ref && matches!(base_arg, None | Some("ref")) {
        let rf = &summary["ref"];
        let mut ref_sets: Vec<&str> = BAR_PC_SETS.to_vec();
        if protocol != "pc" {
            ref_sets.extend_from_slice(BAR_PREDICT_SETS);
        }
        for &nm in BAR_REF_EXTRA_SETS {
            if rf.get(nm).is_some() {
                ref_sets.push(nm);
            }
        }
        ok &= gate_sets(
            ours,
            cand,
            rf,
            "ref",
            &ref_sets,
            BAR_POINTS,
            &mut checks,
            &mut out,
        );
        ok &= gate_latency(ours, cand, rf, "ref", "key_ms", &mut checks, &mut out);
        if matches!(protocol, "pc" | "combined") {
            ok &= gate_latency(ours, cand, rf, "ref", "convert_ms", &mut checks, &mut out);
        }
        if matches!(protocol, "touch" | "combined") {
            ok &= gate_latency(ours, cand, rf, "ref", "next_ms", &mut checks, &mut out);
        }
    }

    if let Some(mm) = ours
        .get("ctx-multiturn")
        .and_then(|x| x.get("multiturn_metrics"))
    {
        let sf = vi(mm, "setup_failures");
        if sf > 0 {
            let _ = writeln!(
                out,
                "FAIL ctx-multiturn setup integrity (0 turn_commit failures): {}",
                sf
            );
            ok = false;
        }
    }

    if checks.is_empty() {
        out.push_str("FAIL bar: no comparable sets or latency metrics found\n");
        return Ok((out, false));
    }

    for (label, value, limit, sign) in &checks {
        let passed = (*value - *limit) * *sign >= 0.0;
        ok &= passed;
        let _ = writeln!(
            out,
            "{} {}: {} (bar {})",
            if passed { "PASS" } else { "FAIL" },
            label,
            py_float(*value),
            py_float(py_round(*limit, 2))
        );
    }

    let here = ja_dir();
    let reported_path = here.join("reported.tsv");
    let reported_lines: Vec<String> = if reported_path.is_file() {
        fs::read_to_string(&reported_path)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .map(ToOwned::to_owned)
            .collect()
    } else {
        Vec::new()
    };
    if !reported_lines.is_empty() {
        let sent_chat_path = here.join("sets/sent-chat.tsv");
        let cand_sent_path = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{}.sent-chat.tsv", cand));
        if !sent_chat_path.is_file() || !cand_sent_path.is_file() {
            let _ = writeln!(
                out,
                "FAIL reported: missing {} or sent-chat.tsv",
                cand_sent_path.file_name().unwrap().to_string_lossy()
            );
            return Ok((out, false));
        }
        let items = read_tsv_lines(&sent_chat_path)?;
        let rows = read_tsv_lines(&cand_sent_path)?;
        for line in &reported_lines {
            let fields: Vec<&str> = line.split('\t').collect();
            let context = fields[0];
            let text = fields[1];
            let keys = fields.get(2).copied().filter(|s| !s.is_empty());
            let tracked = fields.get(3).copied() == Some("track");
            let found = items.iter().zip(&rows).find_map(|(i, r)| {
                if i[0] == context && i[2] == text && keys.is_none_or(|k| i[1] == k) {
                    Some(r)
                } else {
                    None
                }
            });
            let Some(row) = found else {
                ok = false;
                let _ = writeln!(out, "FAIL reported {} not in sent-chat", text);
                continue;
            };
            let passed = row[0] == "0";
            let cands = row.get(3).map(String::as_str).unwrap_or("");
            if tracked {
                let _ = writeln!(
                    out,
                    "{} tracked {} -> {} (rank {}): {}",
                    if passed { "PASS" } else { "INFO" },
                    row[1],
                    text,
                    row[0],
                    cands
                );
            } else {
                ok &= passed;
                let _ = writeln!(
                    out,
                    "{} reported {} -> {} first: {}",
                    if passed { "PASS" } else { "FAIL" },
                    row[1],
                    text,
                    cands
                );
            }
        }
    }

    Ok((out, ok))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sebtype-ja-score-{}-{}-{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    type SetRows<'a> = &'a [(&'a str, &'a [(&'a str, &'a str, &'a str, &'a str)])];
    type OutRows<'a> = &'a [(&'a str, &'a [(i64, &'a str, &'a str, &'a str)])];

    fn write_run(
        run_dir: &Path,
        sets_dir: &Path,
        stack: &str,
        set_rows: SetRows<'_>,
        out_rows: OutRows<'_>,
        key_lines: &[(&str, &[&str])],
    ) -> PathBuf {
        fs::create_dir_all(run_dir).unwrap();
        fs::create_dir_all(sets_dir).unwrap();
        for &(name, items) in set_rows {
            let mut s = String::new();
            for &(a, b, c, d) in items {
                let _ = writeln!(s, "{}\t{}\t{}\t{}", a, b, c, d);
            }
            fs::write(sets_dir.join(format!("{}.tsv", name)), s).unwrap();
        }
        for &(name, rows) in out_rows {
            let mut s = String::new();
            for &(r0, r1, r2, r3) in rows {
                let _ = writeln!(s, "{}\t{}\t{}\t{}", r0, r1, r2, r3);
            }
            fs::write(run_dir.join(format!("{}.{}.tsv", stack, name)), s).unwrap();
        }
        for &(name, lines) in key_lines {
            let mut s = lines.join("\n");
            s.push('\n');
            fs::write(run_dir.join(format!("{}.{}.tsv.keys", stack, name)), s).unwrap();
        }
        let summary = summarise(run_dir, Some(sets_dir)).unwrap();
        let summary_path = run_dir.join("summary.json");
        fs::write(&summary_path, summary.to_python_json(false, false)).unwrap();
        summary_path
    }

    fn full_stack(
        top1: f64,
        top3: f64,
        include_predict: bool,
        convert_ms: Option<[f64; 2]>,
        next_ms: Option<[f64; 2]>,
        key_ms: Option<[f64; 2]>,
    ) -> Value {
        let mut map = serde_json::Map::new();
        for &name in BAR_PC_SETS {
            map.insert(
                name.to_owned(),
                json!({
                    "items": 100,
                    "top1": top1,
                    "top3": top3,
                    "page1": (top3 + 2.0).min(100.0),
                    "cer": 5.0
                }),
            );
        }
        if include_predict {
            for &name in BAR_PREDICT_SETS {
                map.insert(
                    name.to_owned(),
                    json!({
                        "items": 100,
                        "top1": 10.0,
                        "top3": 20.0,
                        "page1": 30.0,
                        "cer": 50.0
                    }),
                );
            }
        }
        let km = key_ms.unwrap_or([0.2, 0.5]);
        map.insert("key_ms".to_owned(), json!(km));
        map.insert(
            "convert_ms".to_owned(),
            convert_ms.map(|v| json!(v)).unwrap_or(Value::Null),
        );
        map.insert(
            "next_ms".to_owned(),
            next_ms.map(|v| json!(v)).unwrap_or(Value::Null),
        );
        map.insert("rss_mb".to_owned(), json!(40));
        Value::Object(map)
    }

    #[test]
    fn test_levenshtein_and_cer() {
        assert_eq!(levenshtein("日本語", "日本語"), 0);
        assert_eq!(levenshtein("今日は晴れ", "今日は雨"), 2);
        assert_eq!(levenshtein("今日は晴", "今日は雨"), 1);
        assert_eq!(levenshtein("東京", ""), 2);
        assert_eq!(levenshtein("", "大阪"), 2);
    }

    #[test]
    fn test_morphemes_right() {
        assert_eq!(
            morphemes_right(
                "今日はいい天気です",
                &["今日", "は", "いい", "天気", "です"],
                "今日はよい天気です"
            ),
            4
        );
        assert_eq!(
            morphemes_right(
                "私は学生です",
                &["私", "は", "学生", "です"],
                "私は学生です"
            ),
            4
        );
        // Insertion inside a morpheme ("振舞っ" vs "振る舞っ") must NOT count as matched
        assert_eq!(
            morphemes_right("振舞った", &["振舞っ", "た"], "振る舞った"),
            1
        );
    }

    #[test]
    fn test_summarise_and_compare_and_table() {
        let root = temp_dir("sum-cmp-tbl");
        let sets_dir = root.join("sets");
        let set_rows: SetRows<'_> = &[
            (
                "sent-chat",
                &[
                    ("", "kyouhaiitenki", "今日はいい天気", "今日 は いい 天気"),
                    ("", "watashihagakusei", "私は学生", "私 は 学生"),
                ],
            ),
            (
                "typo",
                &[
                    ("", "nihonho", "日本語", "slip"),
                    ("", "toukyo", "東京", "omit"),
                ],
            ),
            (
                "next-chat",
                &[
                    ("明日は", "", "晴れ", "ha|は"),
                    ("昨日は", "", "雨", "ha|は"),
                ],
            ),
        ];
        let out_rows: OutRows<'_> = &[
            (
                "sent-chat",
                &[
                    (
                        0,
                        "kyouhaiitenki",
                        "今日はいい天気",
                        "今日はいい天気|今日は良い天気",
                    ),
                    (1, "watashihagakusei", "私は学生", "私学生|私は学生"),
                ],
            ),
            (
                "typo",
                &[
                    (0, "nihonho", "日本語", "日本語"),
                    (4, "toukyo", "東京", "当教|冬京|東郷"),
                ],
            ),
            (
                "next-chat",
                &[(2, "", "晴れ", "雨|曇り|晴れ"), (-2, "", "雨", "")],
            ),
        ];
        let keys1: &[(&str, &[&str])] = &[
            (
                "sent-chat",
                &["key 100", "key 200", "convert 500", "rss_kb 51200"],
            ),
            ("typo", &["key 150", "convert 600", "rss_kb 61440"]),
            ("next-chat", &["next 300", "rss_kb 40960"]),
        ];
        let keys2: &[(&str, &[&str])] = &[
            (
                "sent-chat",
                &["key 110", "key 210", "convert 520", "rss_kb 51200"],
            ),
            ("typo", &["key 160", "convert 620", "rss_kb 61440"]),
            ("next-chat", &["next 310", "rss_kb 40960"]),
        ];
        let s1 = write_run(
            &root.join("r1"),
            &sets_dir,
            "mozc-pc",
            set_rows,
            out_rows,
            keys1,
        );
        let s2 = write_run(
            &root.join("r2"),
            &sets_dir,
            "mozc-pc",
            set_rows,
            out_rows,
            keys2,
        );

        let d1 = &read_json(&s1).unwrap()["mozc-pc"];
        assert_eq!(d1["sent-chat"]["top1"], 50.0);
        assert_eq!(d1["sent-chat"]["top3"], 100.0);
        assert_eq!(d1["sent-chat"]["page1"], 100.0);
        assert_eq!(d1["sent-chat"]["short"], 50.0);
        assert_eq!(
            d1["sent-chat"]["morpheme_acc"],
            py_round(100.0 * 6.0 / 7.0, 1)
        );
        assert_eq!(
            d1["typo"]["top1_by_kind"],
            json!({"omit": 0.0, "slip": 100.0})
        );
        assert_eq!(d1["typo"]["page1"], 100.0);
        assert_eq!(d1["next-chat"]["items"], 2);
        assert_eq!(d1["next-chat"]["skipped"], 1);
        assert_eq!(d1["next-chat"]["top3"], 100.0);
        assert_eq!(d1["rss_mb"], 60);

        assert_eq!(compare(&s1, &s2).unwrap().1, 0);
        let md = table(&s1, &s2).unwrap();
        assert!(md.contains("Mozc (PC: romaji + Space)"));
        assert!(md.contains("1 skipped"));
        assert!(md.contains("Peak RSS (VmHWM)"));

        let p2 = root.join("r2/mozc-pc.typo.tsv");
        let orig = fs::read_to_string(&p2).unwrap();
        fs::write(&p2, orig.replace("日本語", "ニホンゴ")).unwrap();
        assert_eq!(compare(&s1, &s2).unwrap().1, 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_compare_rejects_latency_regression() {
        let root = temp_dir("lat-reg");
        let sets_dir = root.join("sets");
        let set_rows: SetRows<'_> = &[("sent-chat", &[("", "a", "あ", "あ")])];
        let out_rows: OutRows<'_> = &[("sent-chat", &[(0, "a", "あ", "あ")])];
        let s1 = write_run(
            &root.join("r1"),
            &sets_dir,
            "mozc-pc",
            set_rows,
            out_rows,
            &[("sent-chat", &["key 1000", "rss_kb 1024"])],
        );
        let s2 = write_run(
            &root.join("r2"),
            &sets_dir,
            "mozc-pc",
            set_rows,
            out_rows,
            &[("sent-chat", &["key 2000", "rss_kb 1024"])],
        );
        assert_eq!(compare(&s1, &s2).unwrap().1, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_bar_mozc_not_overridden_by_ref() {
        let root = temp_dir("bar-mozc-ref");
        let s_path = root.join("summary.json");
        let mozc_pc = full_stack(80.0, 90.0, false, Some([0.4, 1.0]), None, None);
        let mozc_touch = full_stack(80.0, 90.0, true, None, Some([0.3, 0.8]), Some([0.5, 1.5]));
        let rf = full_stack(81.0, 90.0, true, Some([0.4, 1.0]), Some([0.3, 0.8]), None);

        let mut cand_below_mozc =
            full_stack(80.0, 90.0, true, Some([0.4, 1.0]), Some([0.3, 0.8]), None);
        cand_below_mozc["sent-chat"]["top1"] = json!(79.5);
        fs::write(
            &s_path,
            json!({"mozc-pc": mozc_pc, "mozc-touch": mozc_touch, "ref": rf, "ja-core": cand_below_mozc})
                .to_string(),
        )
        .unwrap();
        assert!(!bar(&s_path, None, None, None).unwrap().1);

        let mut cand_below_touch =
            full_stack(80.0, 90.0, true, Some([0.4, 1.0]), Some([0.3, 0.8]), None);
        cand_below_touch["predict-chat"]["top1"] = json!(8.5);
        fs::write(
            &s_path,
            json!({"mozc-pc": mozc_pc, "mozc-touch": mozc_touch, "ref": rf, "ja-core": cand_below_touch})
                .to_string(),
        )
        .unwrap();
        assert!(!bar(&s_path, None, None, None).unwrap().1);

        let cand_good = full_stack(80.0, 90.0, true, Some([0.4, 1.0]), Some([0.3, 0.8]), None);
        fs::write(
            &s_path,
            json!({"mozc-pc": mozc_pc, "mozc-touch": mozc_touch, "ref": rf, "ja-core": cand_good})
                .to_string(),
        )
        .unwrap();
        assert!(bar(&s_path, None, None, None).unwrap().1);

        let ref_strong = full_stack(83.0, 90.0, true, Some([0.4, 1.0]), Some([0.3, 0.8]), None);
        fs::write(
            &s_path,
            json!({"mozc-pc": mozc_pc, "mozc-touch": mozc_touch, "ref": ref_strong, "ja-core": cand_good})
                .to_string(),
        )
        .unwrap();
        assert!(!bar(&s_path, None, None, None).unwrap().1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_bar_rejects_missing_sets_or_timings() {
        let root = temp_dir("bar-missing");
        let s_path = root.join("summary.json");
        let mozc_pc = full_stack(80.0, 90.0, false, Some([0.4, 1.0]), None, None);
        let mozc_touch = full_stack(80.0, 90.0, true, None, Some([0.3, 0.8]), None);

        let partial = json!({
            "sent-chat": {"items": 100, "top1": 90.0, "top3": 95.0, "page1": 98.0, "cer": 2.0},
            "key_ms": null,
            "convert_ms": null,
            "next_ms": null,
            "rss_mb": 30
        });
        fs::write(
            &s_path,
            json!({"mozc-pc": partial, "ja-core": partial}).to_string(),
        )
        .unwrap();
        assert!(!bar(&s_path, None, None, None).unwrap().1);

        let pc_no_conv = full_stack(80.0, 90.0, false, None, None, None);
        fs::write(
            &s_path,
            json!({"mozc-pc": mozc_pc, "ja-core": pc_no_conv}).to_string(),
        )
        .unwrap();
        assert!(
            !bar(&s_path, Some("ja-core"), Some("mozc-pc"), None)
                .unwrap()
                .1
        );

        let comb_no_next = full_stack(80.0, 90.0, true, Some([0.4, 1.0]), None, None);
        fs::write(
            &s_path,
            json!({"mozc-pc": mozc_pc, "mozc-touch": mozc_touch, "ja-core": comb_no_next})
                .to_string(),
        )
        .unwrap();
        assert!(!bar(&s_path, None, None, None).unwrap().1);

        fs::write(&s_path, json!({"mozc-pc": mozc_pc}).to_string()).unwrap();
        assert!(!bar(&s_path, None, None, None).unwrap().1);
        assert!(
            !bar(&s_path, Some("mozc-pc"), Some("mozc-pc"), None)
                .unwrap()
                .1
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_bar_touch_only_candidate_passes_without_pc_convert_ms() {
        let root = temp_dir("bar-touch");
        let s_path = root.join("summary.json");
        let mozc_pc = full_stack(80.0, 90.0, false, Some([0.4, 1.0]), None, Some([0.2, 0.5]));
        let mozc_touch = full_stack(80.0, 90.0, true, None, Some([0.3, 0.8]), Some([1.0, 7.0]));
        let touch_cand = full_stack(80.0, 90.0, true, None, Some([0.3, 0.8]), Some([1.0, 6.0]));

        fs::write(
            &s_path,
            json!({"mozc-pc": mozc_pc, "mozc-touch": mozc_touch, "ja-core": touch_cand})
                .to_string(),
        )
        .unwrap();
        assert!(bar(&s_path, None, None, None).unwrap().1);

        let mut touch_slow = touch_cand;
        touch_slow["next_ms"] = json!([1.0, 2.0]);
        fs::write(
            &s_path,
            json!({"mozc-pc": mozc_pc, "mozc-touch": mozc_touch, "ja-core": touch_slow})
                .to_string(),
        )
        .unwrap();
        assert!(!bar(&s_path, None, None, None).unwrap().1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_unmeasured_latency_is_none_and_renders_dash() {
        let root = temp_dir("unmeasured");
        let sets_dir = root.join("sets");
        let s1 = write_run(
            &root.join("r1"),
            &sets_dir,
            "mozc-touch",
            &[("sent-chat", &[("", "a", "あ", "あ")])],
            &[("sent-chat", &[(0, "a", "あ", "あ")])],
            &[("sent-chat", &["key 500", "rss_kb 2048"])],
        );
        let d1 = &read_json(&s1).unwrap()["mozc-touch"];
        assert!(d1["convert_ms"].is_null());
        assert!(d1["next_ms"].is_null());
        assert_eq!(compare(&s1, &s1).unwrap().1, 0);
        let md = table(&s1, &s1).unwrap();
        assert!(md.contains("| Space convert, ms p50 / p95 (run 2 in brackets) | — |"));
        assert!(md.contains("| Zero-query next-word, ms p50 / p95 (run 2 in brackets) | — |"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_compare_rejects_raw_byte_line_ending_diff() {
        let root = temp_dir("crlf");
        let sets_dir = root.join("sets");
        let s1 = write_run(
            &root.join("r1"),
            &sets_dir,
            "mozc-pc",
            &[("sent-chat", &[("", "a", "あ", "あ")])],
            &[("sent-chat", &[(0, "a", "あ", "あ")])],
            &[("sent-chat", &["key 100", "rss_kb 1024"])],
        );
        let s2 = write_run(
            &root.join("r2"),
            &sets_dir,
            "mozc-pc",
            &[("sent-chat", &[("", "a", "あ", "あ")])],
            &[("sent-chat", &[(0, "a", "あ", "あ")])],
            &[("sent-chat", &["key 100", "rss_kb 1024"])],
        );
        let p2 = root.join("r2/mozc-pc.sent-chat.tsv");
        let bytes = fs::read(&p2).unwrap();
        let mut crlf = Vec::new();
        for b in bytes {
            if b == b'\n' {
                crlf.push(b'\r');
            }
            crlf.push(b);
        }
        fs::write(&p2, crlf).unwrap();
        assert_eq!(compare(&s1, &s2).unwrap().1, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_bar_archived_mozc_baseline_file() {
        let baseline = ja_dir().join("baselines/mozc.json");
        assert!(
            baseline.is_file(),
            "archived baselines/mozc.json must exist"
        );
        let archived = read_json(&baseline).unwrap();
        assert!(archived.get("mozc-pc").is_some());
        assert!(archived.get("mozc-touch").is_some());

        let root = temp_dir("archived-mozc");
        let s_path = root.join("summary.json");
        let mut ja_pc = archived["mozc-pc"].clone();
        let ja_touch = archived["mozc-touch"].clone();
        fs::write(
            &s_path,
            json!({"ja-pc": ja_pc, "ja-touch": ja_touch}).to_string(),
        )
        .unwrap();
        assert!(
            !bar(&s_path, Some("ja-pc"), Some("mozc-pc"), None)
                .unwrap()
                .1
        );
        assert!(
            bar(&s_path, Some("ja-pc"), Some("mozc-pc"), Some(&baseline))
                .unwrap()
                .1
        );
        assert!(
            bar(
                &s_path,
                Some("ja-touch"),
                Some("mozc-touch"),
                Some(&baseline)
            )
            .unwrap()
            .1
        );

        let cur = ja_pc["sent-chat"]["top1"].as_f64().unwrap();
        ja_pc["sent-chat"]["top1"] = json!(py_round(cur - 0.5, 1));
        fs::write(&s_path, json!({"ja-pc": ja_pc}).to_string()).unwrap();
        assert!(
            !bar(&s_path, Some("ja-pc"), Some("mozc-pc"), Some(&baseline))
                .unwrap()
                .1
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_bar_requires_extra_ref_sets_and_multiturn_cold_baseline() {
        let root = temp_dir("extra-ref");
        let sets_dir = root.join("sets");
        let s1 = write_run(
            &root.join("r1"),
            &sets_dir,
            "ja-pc",
            &[(
                "ctx-multiturn",
                &[
                    (
                        "",
                        "kue-sa-",
                        "クエーサー",
                        "s=001;action=turn_commit;send=0",
                    ),
                    (
                        "",
                        "kibannwokue-sa-he",
                        "基盤をクエーサーへ",
                        "s=001;action=turn_commit",
                    ),
                    (
                        "監視は",
                        "kue-sa-",
                        "クエーサー",
                        "s=001;action=verify_entity",
                    ),
                    ("", "kue-sa-", "クエーサー", "s=001;action=forget"),
                ],
            )],
            &[(
                "ctx-multiturn",
                &[
                    (2, "kue-sa-", "クエーサー", "食え|食えさ|クエーサー"),
                    (
                        0,
                        "kibannwokue-sa-he",
                        "基盤をクエーサーへ",
                        "基盤をクエーサーへ",
                    ),
                    (0, "kue-sa-", "クエーサー", "クエーサー"),
                    (2, "kue-sa-", "クエーサー", "食え|食えさ|クエーサー"),
                ],
            )],
            &[("ctx-multiturn", &["key 100", "convert 200", "rss_kb 1024"])],
        );
        let mm = &read_json(&s1).unwrap()["ja-pc"]["ctx-multiturn"]["multiturn_metrics"];
        assert_eq!(mm["setup_failures"], 0);
        assert_eq!(mm["entity_cold_top1"], 0.0);
        assert_eq!(mm["entity_cold_non1_n"], 1);
        assert_eq!(mm["entity_learned_top1"], 100.0);
        assert_eq!(mm["forget_clean"], 100.0);
        assert_eq!(mm["forget_changed_on_learn_n"], 1);
        assert_eq!(mm["forget_reverted_pct"], 100.0);

        let s_path = root.join("summary.json");
        let mut rf = full_stack(80.0, 90.0, false, Some([0.4, 1.0]), None, None);
        rf["ctx-long-span"] = json!({"items": 360, "top1": 75.0, "top3": 85.0});
        let mut cand = full_stack(80.0, 90.0, false, Some([0.4, 1.0]), None, None);
        fs::write(&s_path, json!({"ref": rf, "ja-core": cand}).to_string()).unwrap();
        assert!(!bar(&s_path, Some("ja-core"), Some("ref"), None).unwrap().1);
        cand["ctx-long-span"] = json!({"items": 360, "top1": 74.0, "top3": 84.0});
        fs::write(&s_path, json!({"ref": rf, "ja-core": cand}).to_string()).unwrap();
        assert!(bar(&s_path, Some("ja-core"), Some("ref"), None).unwrap().1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_ctx_disambig_by_tag_and_table() {
        let root = temp_dir("ctx-disambig");
        let sets_dir = root.join("sets");
        let cd_set: &[(&str, &str, &str, &str)] = &[
            ("川を渡る\\nその", "hashi", "橋", "tag=homophone;pair=はし"),
            (
                "食事で使う\\nその",
                "hashi",
                "箸",
                "tag=homophone;pair=はし",
            ),
            (
                "大阪出張で乗る\\nその",
                "shinn",
                "新幹線",
                "tag=prefix;pair=しん",
            ),
        ];
        let cd_out: &[(i64, &str, &str, &str)] = &[
            (0, "hashi", "橋", "橋|箸|端"),
            (1, "hashi", "箸", "橋|箸|端"),
            (0, "shinn", "新幹線", "新幹線|診察|申請"),
        ];
        let s1 = write_run(
            &root.join("r1"),
            &sets_dir,
            "ja-touch",
            &[("ctx-disambig", cd_set)],
            &[("ctx-disambig", cd_out)],
            &[("ctx-disambig", &["key 100", "rss_kb 1024"])],
        );
        let d1 = &read_json(&s1).unwrap()["ja-touch"]["ctx-disambig"];
        assert_eq!(d1["by_tag"]["homophone"]["n"], 2);
        assert_eq!(d1["by_tag"]["homophone"]["top1"], 50.0);
        assert_eq!(d1["by_tag"]["prefix"]["n"], 1);
        assert_eq!(d1["by_tag"]["prefix"]["top1"], 100.0);
        assert_eq!(d1["key_ms"], json!([0.1, 0.1]));
        let md = table(&s1, &s1).unwrap();
        assert!(md.contains("Context disambiguation"));
        assert!(md.contains("`ctx-disambig` [homophone]"));

        let s2 = write_run(
            &root.join("r2"),
            &sets_dir,
            "ja-touch",
            &[
                ("sent-chat", &[("昨日", "hashi", "橋", "")]),
                ("ctx-disambig", cd_set),
                ("next-ctx-multiturn", &[("昨日\\n駅", "", "出発", "ni|に")]),
            ],
            &[
                ("sent-chat", &[(0, "hashi", "橋", "橋")]),
                ("ctx-disambig", cd_out),
                ("next-ctx-multiturn", &[(0, "", "出発", "出発")]),
            ],
            &[
                ("sent-chat", &["key 100", "rss_kb 1024"]),
                ("ctx-disambig", &["key 9000", "rss_kb 1024"]),
                ("next-ctx-multiturn", &["next 8000", "rss_kb 1024"]),
            ],
        );
        let st2 = &read_json(&s2).unwrap()["ja-touch"];
        assert_eq!(st2["key_ms"], json!([0.1, 0.1]));
        assert!(st2["next_ms"].is_null());
        assert_eq!(st2["ctx-disambig"]["key_ms"], json!([9.0, 9.0]));
        assert_eq!(st2["next-ctx-multiturn"]["next_ms"], json!([8.0, 8.0]));

        let _ = fs::remove_dir_all(&root);
    }
}
