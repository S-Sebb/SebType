//! Chinese 4-tier evaluation scorer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::difflib::SequenceMatcher;
use crate::py_compat::{find_repo_root, py_float, py_repr, py_round, py_round_i64, JsonOut};
use crate::zh_dict_meta::{can_spell_exact, can_spell_exact_prefix, load_zh_dict_meta};

pub const STACKS: &[(&str, &str)] = &[
    ("rime", "Legacy: Rime, rime-ice + 白霜 + octagram"),
    ("pinyin", "SebType's PinyinEngine alone (zh.dict, #564)"),
    (
        "model",
        "PinyinEngine, re-ranked by SebType's Chinese model",
    ),
    ("gen", "… and the model's own candidates"),
    (
        "core",
        "SebType's 中文: the model around PinyinEngine in core/ (#264, #564)",
    ),
    ("ref", "… with the reference model (the default branch's)"),
    (
        "pinyin-core",
        "SebType's 中文: the model around PinyinEngine in core/ (#564)",
    ),
];

const BAR_TIME: f64 = 1.25;

#[derive(Debug, Clone)]
pub struct ManifestEntry {
    pub name: String,
    pub file: String,
    pub tier: i32,
    pub role: String,
    pub fuzzy_mask: i32,
    pub touch: i32,
    pub nine_key: i32,
    pub session: i32,
    pub bar_tol: f64,
    pub extra_opts: String,
}

pub fn zh_dir() -> PathBuf {
    find_repo_root().join("android/test/chinese-lm")
}

pub fn load_manifest(manifest_path: &Path) -> (Vec<ManifestEntry>, HashMap<String, ManifestEntry>) {
    let Ok(text) = fs::read_to_string(manifest_path) else {
        return (Vec::new(), HashMap::new());
    };
    let mut lines = text.lines();
    let Some(hdr_line) = lines.next() else {
        return (Vec::new(), HashMap::new());
    };
    let hdr: Vec<&str> = hdr_line.split('\t').collect();
    let idx = |col: &str| hdr.iter().position(|&h| h == col);
    let (
        Some(i_name),
        Some(i_file),
        Some(i_tier),
        Some(i_role),
        Some(i_fm),
        Some(i_touch),
        Some(i_nk),
        Some(i_sess),
        Some(i_tol),
    ) = (
        idx("name"),
        idx("file"),
        idx("tier"),
        idx("role"),
        idx("fuzzyMask"),
        idx("touch"),
        idx("nineKey"),
        idx("session"),
        idx("bar_tol"),
    )
    else {
        return (Vec::new(), HashMap::new());
    };
    let i_extra = idx("extraOpts");
    let mut rows = Vec::new();
    let mut by_name = HashMap::new();
    for line in lines {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() <= i_tol {
            continue;
        }
        let extra_opts = i_extra
            .and_then(|ix| parts.get(ix))
            .copied()
            .unwrap_or("")
            .to_owned();
        let entry = ManifestEntry {
            name: parts[i_name].to_owned(),
            file: parts[i_file].to_owned(),
            tier: parts[i_tier].parse().unwrap_or(0),
            role: parts[i_role].to_owned(),
            fuzzy_mask: parts[i_fm].parse().unwrap_or(0),
            touch: parts[i_touch].parse().unwrap_or(0),
            nine_key: parts[i_nk].parse().unwrap_or(0),
            session: parts[i_sess].parse().unwrap_or(0),
            bar_tol: parts[i_tol].parse().unwrap_or(0.0),
            extra_opts,
        };
        by_name.insert(entry.name.clone(), entry.clone());
        rows.push(entry);
    }
    (rows, by_name)
}

fn pct(n: usize, d: usize) -> f64 {
    if d == 0 {
        0.0
    } else {
        py_round(100.0 * n as f64 / d as f64, 1)
    }
}

fn percentile(xs: &[f64], p: f64) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut s = xs.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let idx = (s.len() - 1).min((s.len() as f64 * p) as usize);
    py_round(s[idx] / 1000.0, 2)
}

fn min_compound_u(seg_words: &[&str], dict_words: &HashMap<String, f64>) -> Option<f64> {
    if dict_words.is_empty() || seg_words.is_empty() {
        return None;
    }
    let mut best: Option<f64> = None;
    for &w in seg_words {
        if w.chars().count() >= 2 {
            if let Some(&u) = dict_words.get(w) {
                if best.is_none_or(|b| u < b) {
                    best = Some(u);
                }
            }
        }
    }
    best
}

/// Standard Levenshtein character edit distance.
pub fn edit_distance(a: &[char], b: &[char]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

pub fn words_right(target: &str, words: &[&str], top1: &str) -> usize {
    let t_chars: Vec<char> = target.chars().collect();
    let p_chars: Vec<char> = top1.chars().collect();
    if t_chars.is_empty() || p_chars.is_empty() || words.is_empty() {
        return 0;
    }
    let matcher = SequenceMatcher::new(&t_chars, &p_chars);
    let blocks = matcher.get_matching_blocks();
    // Require each word to lie contiguously inside a single matching block (rejecting garbage
    // inserted inside a word), and penalize extra unmatched garbage characters in `top1`.
    let mut right = 0usize;
    let mut at = 0usize;
    for &w in words {
        let len = w.chars().count();
        if len > 0
            && blocks
                .iter()
                .any(|b| b.size > 0 && at >= b.a && at + len <= b.a + b.size)
        {
            right += 1;
        }
        at += len;
    }
    let net_extra = p_chars.len().saturating_sub(t_chars.len());
    if net_extra > 0 && right > 0 {
        let mut penalty = (net_extra * words.len()) / t_chars.len().max(1);
        if penalty == 0 && right == words.len() {
            penalty = 1;
        }
        right = right.saturating_sub(penalty);
    }
    right
}

struct SessionNote {
    s: String,
    action: String,
    send: bool,
    no_hijack: Vec<String>,
}

fn parse_session_note(note: &str) -> SessionNote {
    let mut res = SessionNote {
        s: String::new(),
        action: "verify".to_owned(),
        send: true,
        no_hijack: Vec::new(),
    };
    for tok in note.split(';') {
        if let Some(v) = tok.strip_prefix("s=") {
            res.s = v.to_owned();
        } else if let Some(v) = tok.strip_prefix("send=") {
            res.send = v != "0";
        } else if let Some(v) = tok.strip_prefix("action=") {
            res.action = v.to_owned();
        } else if let Some(v) = tok.strip_prefix("no_hijack=") {
            res.no_hijack = v
                .split(',')
                .filter(|x| !x.is_empty())
                .map(ToOwned::to_owned)
                .collect();
        }
    }
    res
}

fn resolve_set_path<'a>(
    sets_dir: &Path,
    name: &str,
    by_name: &'a HashMap<String, ManifestEntry>,
) -> (PathBuf, Option<&'a ManifestEntry>) {
    let is_dev = name.starts_with("dev-");
    let base = name.strip_prefix("dev-").unwrap_or(name);
    let entry = by_name.get(base);
    if let Some(e) = entry {
        let fname = if is_dev {
            format!("dev-{}", e.file)
        } else {
            e.file.clone()
        };
        let p = sets_dir.join(fname);
        if p.is_file() {
            return (p, Some(e));
        }
    }
    (sets_dir.join(format!("{}.tsv", name)), entry)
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

fn read_nonempty_tsv(path: &Path) -> Result<Vec<Vec<String>>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split('\t').map(ToOwned::to_owned).collect())
        .collect())
}

pub fn summarise(out: &Path, sets: Option<&Path>) -> Result<JsonOut, String> {
    let repo = find_repo_root();
    let here = repo.join("android/test/chinese-lm");
    let default_sets = here.join("sets");
    let sets_dir = sets.unwrap_or(&default_sets);
    let (_, by_name) = load_manifest(&default_sets.join("manifest.tsv"));
    let dict_meta = load_zh_dict_meta(&repo.join("data/chinese/zh.dict"));
    let char_reads = dict_meta.as_ref().map(|d| &d.char_reads);
    let dict_words = dict_meta.as_ref().map(|d| &d.words);

    let mut summary = JsonOut::obj();
    for &(stack, _) in STACKS {
        let files = glob_stack_tsvs(out, stack);
        if files.is_empty() {
            continue;
        }
        let mut s_obj = JsonOut::obj();
        let mut keys_t: Vec<f64> = Vec::new();
        let mut nxt_t: Vec<f64> = Vec::new();
        let mut rss: i64 = 0;

        for f in files {
            let fname = f.file_name().and_then(|x| x.to_str()).unwrap();
            let stem = fname.strip_suffix(".tsv").unwrap();
            let name = stem.split_once('.').unwrap().1;
            let kind = name.strip_prefix("dev-").unwrap_or(name);
            let (set_path, entry) = resolve_set_path(sets_dir, name, &by_name);
            let role = entry.map(|e| e.role.as_str()).unwrap_or("");
            let fuzzy_mask = entry.map(|e| e.fuzzy_mask).unwrap_or(0);
            let nine_key = entry.map(|e| e.nine_key).unwrap_or(0);
            let is_interactive = role == "interactive" || kind == "progressive-ux";
            let is_session = !is_interactive
                && entry
                    .map(|e| e.session == 1)
                    .unwrap_or_else(|| kind == "user-learn" || kind == "ctx-multiturn");
            let is_multiturn = role == "multiturn" || kind == "ctx-multiturn";

            let items = read_nonempty_tsv(&set_path)?;
            let rows = read_nonempty_tsv(&f)?;
            if rows.len() != items.len() {
                return Err(format!(
                    "{}: {} of {} items",
                    f.display(),
                    rows.len(),
                    items.len()
                ));
            }
            let ranks: Vec<i64> = rows
                .iter()
                .map(|r| r[0].parse::<i64>().unwrap_or(-1))
                .collect();
            let n = ranks.len();

            let mut m = JsonOut::obj();

            if is_multiturn {
                let mut turn_ranks = Vec::new();
                let mut ent_ranks = Vec::new();
                let mut cold_rank: HashMap<String, i64> = HashMap::new();
                let mut ent_rank: HashMap<String, i64> = HashMap::new();
                let mut ent_cold_ranks = Vec::new();
                let mut ent_learned_ok = 0usize;
                let mut ent_cold_non1_n = 0usize;
                let mut fg_ok = 0usize;
                let mut fg_n = 0usize;
                let mut fg_changed_n = 0usize;
                let mut fg_reverted_ok = 0usize;
                let mut setup_fail_sessions: HashSet<String> = HashSet::new();

                for (it, &rank) in items.iter().zip(&ranks) {
                    let note = it.get(3).map(String::as_str).unwrap_or("");
                    let sn = parse_session_note(note);
                    if rank == -2 {
                        let key = if sn.s.is_empty() {
                            format!("row_{}", setup_fail_sessions.len())
                        } else {
                            sn.s.clone()
                        };
                        setup_fail_sessions.insert(key);
                        continue;
                    }
                    if sn.action == "turn_commit" && !sn.send {
                        cold_rank.insert(sn.s.clone(), rank);
                    } else if sn.action == "verify_turn" {
                        turn_ranks.push(rank);
                    } else if sn.action == "verify_entity" {
                        ent_ranks.push(rank);
                        ent_rank.insert(sn.s.clone(), rank);
                        if let Some(&cr) = cold_rank.get(&sn.s) {
                            ent_cold_ranks.push(cr);
                            if cr != 0 {
                                ent_cold_non1_n += 1;
                                if rank == 0 {
                                    ent_learned_ok += 1;
                                }
                            }
                        }
                    } else if sn.action == "forget" {
                        fg_n += 1;
                        if let Some(&cr) = cold_rank.get(&sn.s) {
                            let reverted = rank == cr;
                            if reverted {
                                fg_ok += 1;
                            }
                            if cr != 0 && ent_rank.get(&sn.s).copied() == Some(0) {
                                fg_changed_n += 1;
                                if reverted {
                                    fg_reverted_ok += 1;
                                }
                            }
                        } else if rank != 0 {
                            fg_ok += 1;
                        }
                    }
                }
                let mut verify_ranks = Vec::with_capacity(turn_ranks.len() + ent_ranks.len());
                verify_ranks.extend_from_slice(&turn_ranks);
                verify_ranks.extend_from_slice(&ent_ranks);
                let vn = verify_ranks.len();

                m.push(("items".to_owned(), JsonOut::Int(n as i64)));
                m.push(("verify_items".to_owned(), JsonOut::Int(vn as i64)));
                m.push((
                    "top1".to_owned(),
                    JsonOut::Float(pct(verify_ranks.iter().filter(|&&r| r == 0).count(), vn)),
                ));
                m.push((
                    "top3".to_owned(),
                    JsonOut::Float(pct(
                        verify_ranks
                            .iter()
                            .filter(|&&r| (0..3).contains(&r))
                            .count(),
                        vn,
                    )),
                ));
                m.push((
                    "page1".to_owned(),
                    JsonOut::Float(pct(
                        verify_ranks
                            .iter()
                            .filter(|&&r| (0..6).contains(&r))
                            .count(),
                        vn,
                    )),
                ));
                m.push((
                    "multiturn_metrics".to_owned(),
                    JsonOut::Obj(vec![
                        (
                            "setup_failures".to_owned(),
                            JsonOut::Int(setup_fail_sessions.len() as i64),
                        ),
                        ("turn_n".to_owned(), JsonOut::Int(turn_ranks.len() as i64)),
                        (
                            "turn_top1".to_owned(),
                            JsonOut::Float(pct(
                                turn_ranks.iter().filter(|&&r| r == 0).count(),
                                turn_ranks.len(),
                            )),
                        ),
                        (
                            "turn_top3".to_owned(),
                            JsonOut::Float(pct(
                                turn_ranks.iter().filter(|&&r| (0..3).contains(&r)).count(),
                                turn_ranks.len(),
                            )),
                        ),
                        ("entity_n".to_owned(), JsonOut::Int(ent_ranks.len() as i64)),
                        (
                            "entity_top1".to_owned(),
                            JsonOut::Float(pct(
                                ent_ranks.iter().filter(|&&r| r == 0).count(),
                                ent_ranks.len(),
                            )),
                        ),
                        (
                            "entity_top3".to_owned(),
                            JsonOut::Float(pct(
                                ent_ranks.iter().filter(|&&r| (0..3).contains(&r)).count(),
                                ent_ranks.len(),
                            )),
                        ),
                        (
                            "entity_cold_top1".to_owned(),
                            JsonOut::Float(pct(
                                ent_cold_ranks.iter().filter(|&&r| r == 0).count(),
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
            } else if is_interactive {
                let mut pass_n = 0usize;
                let mut top3_n = 0usize;
                let mut page1_n = 0usize;
                let mut pick_failures = 0usize;
                let mut churns: Vec<f64> = Vec::new();
                let mut by_kind: BTreeMap<String, Vec<bool>> = BTreeMap::new();
                for (it, r) in items.iter().zip(&rows) {
                    let rank = r[0].parse::<i64>().unwrap_or(-1);
                    if rank == -2 {
                        pick_failures += 1;
                    }
                    let note = it.get(3).map(String::as_str).unwrap_or("");
                    let kname = note
                        .split(';')
                        .find_map(|tok| tok.strip_prefix("kind="))
                        .unwrap_or("other");
                    let ok = if kname == "user_learn_typo" {
                        (0..3).contains(&rank)
                    } else {
                        rank == 0
                    };
                    if rank == 0 {
                        pass_n += 1;
                    }
                    if (0..3).contains(&rank) {
                        top3_n += 1;
                    }
                    if (0..6).contains(&rank) {
                        page1_n += 1;
                    }
                    by_kind.entry(kname.to_owned()).or_default().push(ok);
                    if let Some(tags_col) = r.get(4) {
                        for tok in tags_col.split(';') {
                            if let Some(cs) = tok.strip_prefix("churn=") {
                                if let Ok(v) = cs.parse::<f64>() {
                                    churns.push(v);
                                }
                            }
                        }
                    }
                }
                let mean_churn = if churns.is_empty() {
                    0.0
                } else {
                    py_round(churns.iter().sum::<f64>() / churns.len() as f64, 2)
                };
                let p95_churn = if churns.is_empty() {
                    0.0
                } else {
                    let mut sc = churns.clone();
                    sc.sort_by(|a, b| a.total_cmp(b));
                    let ix = (sc.len() - 1).min((sc.len() as f64 * 0.95) as usize);
                    py_round(sc[ix], 2)
                };
                let total_ok: usize = by_kind
                    .values()
                    .flat_map(|v| v.iter())
                    .filter(|&&b| b)
                    .count();
                m.push(("items".to_owned(), JsonOut::Int(n as i64)));
                m.push(("top1".to_owned(), JsonOut::Float(pct(pass_n, n))));
                m.push(("top3".to_owned(), JsonOut::Float(pct(top3_n, n))));
                m.push(("page1".to_owned(), JsonOut::Float(pct(page1_n, n))));
                m.push((
                    "interactive_metrics".to_owned(),
                    JsonOut::Obj(vec![
                        ("pass_n".to_owned(), JsonOut::Int(total_ok as i64)),
                        ("pass_rate".to_owned(), JsonOut::Float(pct(total_ok, n))),
                        (
                            "pick_failures".to_owned(),
                            JsonOut::Int(pick_failures as i64),
                        ),
                        ("mean_churn".to_owned(), JsonOut::Float(mean_churn)),
                        ("p95_churn".to_owned(), JsonOut::Float(p95_churn)),
                        (
                            "by_kind".to_owned(),
                            JsonOut::Obj(
                                by_kind
                                    .into_iter()
                                    .map(|(k, v)| {
                                        let ok = v.iter().filter(|&&b| b).count();
                                        (
                                            k,
                                            JsonOut::Obj(vec![
                                                ("n".to_owned(), JsonOut::Int(v.len() as i64)),
                                                (
                                                    "pass".to_owned(),
                                                    JsonOut::Float(pct(ok, v.len())),
                                                ),
                                            ]),
                                        )
                                    })
                                    .collect(),
                            ),
                        ),
                    ]),
                ));
            } else if is_session {
                let mut rec_ok = 0usize;
                let mut rec_n = 0usize;
                let mut pre_non1_n = 0usize;
                let mut ap_ok = 0usize;
                let mut ap_n = 0usize;
                let mut tl_ok = 0usize;
                let mut tl_top3 = 0usize;
                let mut tl_n = 0usize;
                let mut fg_ok = 0usize;
                let mut fg_n = 0usize;
                let mut verify_ranks = Vec::new();
                let mut last_commit_rank: HashMap<String, i64> = HashMap::new();

                for (it, r) in items.iter().zip(&rows) {
                    let note = it.get(3).map(String::as_str).unwrap_or("");
                    let sn = parse_session_note(note);
                    let rank = r[0].parse::<i64>().unwrap_or(-1);
                    let cands: Vec<&str> = r
                        .get(3)
                        .filter(|s| !s.is_empty())
                        .map(|s| s.split('|').collect())
                        .unwrap_or_default();
                    if sn.action == "commit" || sn.action == "commit_top1" {
                        last_commit_rank.insert(sn.s.clone(), rank);
                    } else if sn.action == "verify_recall" {
                        rec_n += 1;
                        let pre_r = last_commit_rank.get(&sn.s).copied().unwrap_or(-1);
                        if pre_r != 0 {
                            pre_non1_n += 1;
                            if rank == 0 {
                                rec_ok += 1;
                            }
                        }
                        verify_ranks.push(rank);
                    } else if sn.action == "verify_typo_learn" {
                        tl_n += 1;
                        if rank == 0 {
                            tl_ok += 1;
                        }
                        if (0..3).contains(&rank) {
                            tl_top3 += 1;
                        }
                        verify_ranks.push(rank);
                    } else if sn.action == "verify_antipoison" {
                        ap_n += 1;
                        let top6 = &cands[..cands.len().min(6)];
                        let bad = sn.no_hijack.iter().any(|b| top6.contains(&b.as_str()));
                        if !bad {
                            ap_ok += 1;
                        }
                        verify_ranks.push(rank);
                    } else if sn.action == "forget" {
                        fg_n += 1;
                        if let Some(&prev) = last_commit_rank.get(&sn.s) {
                            if rank == prev {
                                fg_ok += 1;
                            }
                        } else if rank != 0 {
                            fg_ok += 1;
                        }
                    }
                }
                let vn = verify_ranks.len();
                m.push(("items".to_owned(), JsonOut::Int(n as i64)));
                m.push(("verify_items".to_owned(), JsonOut::Int(vn as i64)));
                m.push((
                    "top1".to_owned(),
                    JsonOut::Float(pct(verify_ranks.iter().filter(|&&r| r == 0).count(), vn)),
                ));
                m.push((
                    "top3".to_owned(),
                    JsonOut::Float(pct(
                        verify_ranks
                            .iter()
                            .filter(|&&r| (0..3).contains(&r))
                            .count(),
                        vn,
                    )),
                ));
                m.push((
                    "page1".to_owned(),
                    JsonOut::Float(pct(
                        verify_ranks
                            .iter()
                            .filter(|&&r| (0..6).contains(&r))
                            .count(),
                        vn,
                    )),
                ));
                m.push((
                    "session_metrics".to_owned(),
                    JsonOut::Obj(vec![
                        ("recall_n".to_owned(), JsonOut::Int(rec_n as i64)),
                        (
                            "recall_pre_non1_n".to_owned(),
                            JsonOut::Int(pre_non1_n as i64),
                        ),
                        (
                            "recall_top1".to_owned(),
                            JsonOut::Float(pct(rec_ok, pre_non1_n)),
                        ),
                        ("antipoison_n".to_owned(), JsonOut::Int(ap_n as i64)),
                        (
                            "antipoison_clean".to_owned(),
                            JsonOut::Float(pct(ap_ok, ap_n)),
                        ),
                        ("typo_learn_n".to_owned(), JsonOut::Int(tl_n as i64)),
                        (
                            "typo_learn_top1".to_owned(),
                            JsonOut::Float(pct(tl_ok, tl_n)),
                        ),
                        (
                            "typo_learn_top3".to_owned(),
                            JsonOut::Float(pct(tl_top3, tl_n)),
                        ),
                        ("forget_n".to_owned(), JsonOut::Int(fg_n as i64)),
                        ("forget_clean".to_owned(), JsonOut::Float(pct(fg_ok, fg_n))),
                    ]),
                ));
            } else {
                m.push(("items".to_owned(), JsonOut::Int(n as i64)));
                m.push((
                    "top1".to_owned(),
                    JsonOut::Float(pct(ranks.iter().filter(|&&r| r == 0).count(), n)),
                ));
                m.push((
                    "top3".to_owned(),
                    JsonOut::Float(pct(
                        ranks.iter().filter(|&&r| (0..3).contains(&r)).count(),
                        n,
                    )),
                ));
                m.push((
                    "page1".to_owned(),
                    JsonOut::Float(pct(
                        ranks.iter().filter(|&&r| (0..6).contains(&r)).count(),
                        n,
                    )),
                ));

                // Deep recall metrics for rare-exact-recall
                if role == "rare_recall" || kind == "rare-exact-recall" {
                    let top6_cnt = ranks.iter().filter(|&&r| (0..6).contains(&r)).count();
                    let top32_cnt = ranks.iter().filter(|&&r| (0..32).contains(&r)).count();
                    let top128_cnt = ranks.iter().filter(|&&r| (0..128).contains(&r)).count();
                    let miss128_cnt = n.saturating_sub(top128_cnt);
                    m.push(("top6".to_owned(), JsonOut::Float(pct(top6_cnt, n))));
                    m.push(("top32".to_owned(), JsonOut::Float(pct(top32_cnt, n))));
                    m.push(("top128".to_owned(), JsonOut::Float(pct(top128_cnt, n))));
                    m.push(("miss_128".to_owned(), JsonOut::Int(miss128_cnt as i64)));
                    m.push((
                        "miss_128_pct".to_owned(),
                        JsonOut::Float(pct(miss128_cnt, n)),
                    ));
                    let mut by_slice: BTreeMap<String, Vec<i64>> = BTreeMap::new();
                    for (it, &r) in items.iter().zip(&ranks) {
                        let note = it.get(3).map(String::as_str).unwrap_or("");
                        let sl = note
                            .split(';')
                            .find_map(|tok| tok.strip_prefix("slice="))
                            .unwrap_or("other");
                        by_slice.entry(sl.to_owned()).or_default().push(r);
                    }
                    if !by_slice.is_empty() {
                        m.push((
                            "by_slice".to_owned(),
                            JsonOut::Obj(
                                by_slice
                                    .into_iter()
                                    .map(|(k, v)| {
                                        let t1 = v.iter().filter(|&&x| x == 0).count();
                                        let t6 = v.iter().filter(|&&x| (0..6).contains(&x)).count();
                                        let t32 =
                                            v.iter().filter(|&&x| (0..32).contains(&x)).count();
                                        let t128 =
                                            v.iter().filter(|&&x| (0..128).contains(&x)).count();
                                        let m128 = v.len().saturating_sub(t128);
                                        (
                                            k,
                                            JsonOut::Obj(vec![
                                                ("n".to_owned(), JsonOut::Int(v.len() as i64)),
                                                (
                                                    "top1".to_owned(),
                                                    JsonOut::Float(pct(t1, v.len())),
                                                ),
                                                (
                                                    "top6".to_owned(),
                                                    JsonOut::Float(pct(t6, v.len())),
                                                ),
                                                (
                                                    "top32".to_owned(),
                                                    JsonOut::Float(pct(t32, v.len())),
                                                ),
                                                (
                                                    "top128".to_owned(),
                                                    JsonOut::Float(pct(t128, v.len())),
                                                ),
                                                ("miss_128".to_owned(), JsonOut::Int(m128 as i64)),
                                            ]),
                                        )
                                    })
                                    .collect(),
                            ),
                        ));
                    }
                }

                let is_next = role == "next" || kind.starts_with("next-");
                if !is_next {
                    let mut short = 0usize;
                    let mut wrong_len = 0usize;
                    let mut clone_n = 0usize;
                    let mut clone_bad = 0usize;
                    let mut miss3_n = 0usize;
                    let mut prefix_ok = 0usize;
                    let mut hijack_n = 0usize;
                    let mut hijack_bad = 0usize;
                    let mut p1_slots = 0usize;
                    let mut p1_clutter = 0usize;
                    let mut partial_p1_miss = 0usize;
                    let mut top1_tags: BTreeMap<String, usize> = BTreeMap::new();
                    let mut hijack_tags: BTreeMap<String, usize> = BTreeMap::new();
                    let mut has_any_tags = false;
                    let check_exact_hijack = fuzzy_mask == 0
                        && nine_key == 0
                        && matches!(
                            role,
                            "chat"
                                | "sent"
                                | "compounds"
                                | "spoken"
                                | "three_syl"
                                | "touch_exact"
                                | "long"
                        );
                    let check_p1_clutter = fuzzy_mask == 0
                        && nine_key == 0
                        && (check_exact_hijack || role == "exact_protect");

                    for (it, r) in items.iter().zip(&rows) {
                        let tgt = it[2].as_str();
                        let tgt_len = tgt.chars().count();
                        let cands: Vec<&str> = r
                            .get(3)
                            .filter(|s| !s.is_empty())
                            .map(|s| s.split('|').collect())
                            .unwrap_or_default();
                        let tags: Vec<&str> = r
                            .get(4)
                            .filter(|s| !s.is_empty())
                            .map(|s| s.split('|').collect())
                            .unwrap_or_default();
                        if !tags.is_empty() {
                            has_any_tags = true;
                        }
                        let top1 = cands.first().copied().unwrap_or("");
                        let top1_len = top1.chars().count();
                        let t0 = tags.first().copied().unwrap_or("W");
                        *top1_tags.entry(t0.to_owned()).or_insert(0) += 1;
                        if top1_len < tgt_len {
                            short += 1;
                        }
                        if top1_len != tgt_len {
                            wrong_len += 1;
                        }
                        let page1_cands = &cands[..cands.len().min(6)];
                        if tgt_len >= 3 {
                            clone_n += 1;
                            // Catch near-clones sharing ANY (n-1) prefix (including tgt's prefix)
                            // across all of page 1 (slots #1..#6).
                            let mut pref_seen: HashSet<(usize, String)> = HashSet::new();
                            let mut dup = false;
                            for &c in page1_cands {
                                let clen = c.chars().count();
                                if clen >= 3 {
                                    let pref: String = c.chars().take(clen - 1).collect();
                                    if !pref_seen.insert((clen, pref)) {
                                        dup = true;
                                        break;
                                    }
                                }
                            }
                            if dup {
                                clone_bad += 1;
                            }
                            if r[0].parse::<i64>().unwrap_or(-1) != 0 {
                                miss3_n += 1;
                                let tgt_p2: String = tgt.chars().take(2).collect();
                                if page1_cands.iter().any(|c| c.starts_with(&tgt_p2)) {
                                    prefix_ok += 1;
                                }
                                let top6_tags = &tags[..tags.len().min(6)];
                                if top6_tags.iter().any(|tg| tg.contains('P')) {
                                    partial_p1_miss += 1;
                                }
                            }
                        }
                        if check_p1_clutter {
                            let mut seen_pref: HashSet<(usize, String)> = HashSet::new();
                            for &c in page1_cands {
                                p1_slots += 1;
                                let clen = c.chars().count();
                                let is_clone = if clen >= 3 {
                                    let pref: String = c.chars().take(clen - 1).collect();
                                    !seen_pref.insert((clen, pref))
                                } else {
                                    false
                                };
                                // Never penalize the ground-truth target itself as clutter.
                                if c == tgt {
                                    continue;
                                }
                                let is_non_exact = char_reads.is_some_and(|cr| {
                                    !can_spell_exact(c, &it[1], cr)
                                        && !can_spell_exact_prefix(c, &it[1], cr)
                                });
                                if is_clone || is_non_exact {
                                    p1_clutter += 1;
                                }
                            }
                        }
                        if role == "exact_protect" {
                            let note = it.get(3).map(String::as_str).unwrap_or("");
                            if let Some(rest) = note.strip_prefix("no_hijack=") {
                                hijack_n += 1;
                                let bads: Vec<&str> = rest.split(',').collect();
                                // Check ALL of page 1 (slots #1..#6), not just top-3.
                                for (idx_c, &c_txt) in page1_cands.iter().enumerate() {
                                    if bads.contains(&c_txt) {
                                        hijack_bad += 1;
                                        let ht = tags.get(idx_c).copied().unwrap_or("W");
                                        *hijack_tags.entry(ht.to_owned()).or_insert(0) += 1;
                                        break;
                                    }
                                }
                            }
                        } else if check_exact_hijack {
                            if let Some(cr) = char_reads {
                                if !top1.is_empty() {
                                    hijack_n += 1;
                                    // Count wrong-length top-1 hijacks as well as non-exact same-length hijacks.
                                    if top1_len != tgt_len || !can_spell_exact(top1, &it[1], cr) {
                                        hijack_bad += 1;
                                        *hijack_tags.entry(t0.to_owned()).or_insert(0) += 1;
                                    }
                                }
                            }
                        }
                    }
                    m.push(("wrong_len".to_owned(), JsonOut::Float(pct(wrong_len, n))));
                    m.push(("short".to_owned(), JsonOut::Float(pct(short, n))));
                    if has_any_tags && !top1_tags.is_empty() {
                        m.push((
                            "top1_tags".to_owned(),
                            JsonOut::Obj(
                                top1_tags
                                    .into_iter()
                                    .map(|(k, v)| (k, JsonOut::Float(pct(v, n))))
                                    .collect(),
                            ),
                        ));
                    }
                    if clone_n > 0 {
                        m.push((
                            "clone_clutter".to_owned(),
                            JsonOut::Float(pct(clone_bad, clone_n)),
                        ));
                    }
                    if p1_slots > 0 {
                        m.push((
                            "page1_clutter".to_owned(),
                            JsonOut::Float(pct(p1_clutter, p1_slots)),
                        ));
                    }
                    if miss3_n > 0 {
                        m.push((
                            "prefix_reach".to_owned(),
                            JsonOut::Float(pct(prefix_ok, miss3_n)),
                        ));
                        if has_any_tags {
                            m.push((
                                "miss_partial_p1".to_owned(),
                                JsonOut::Float(pct(partial_p1_miss, miss3_n)),
                            ));
                        }
                    }
                    if hijack_n > 0 {
                        m.push((
                            "hijack_rate".to_owned(),
                            JsonOut::Float(pct(hijack_bad, hijack_n)),
                        ));
                        if has_any_tags && !hijack_tags.is_empty() {
                            m.push((
                                "hijack_tags".to_owned(),
                                JsonOut::Obj(
                                    hijack_tags
                                        .into_iter()
                                        .map(|(k, v)| (k, JsonOut::Int(v as i64)))
                                        .collect(),
                                ),
                            ));
                        }
                    }
                }

                // Normalized edit-distance CER across all clause & typo sets
                if matches!(
                    role,
                    "sent"
                        | "long"
                        | "chat"
                        | "touch_exact"
                        | "typo"
                        | "slips"
                        | "long_typo"
                        | "touch_slips"
                        | "multi_slip"
                        | "slip_archetypes"
                        | "fuzzy_on"
                        | "fuzzy_on_exact"
                        | "mixed_abbr"
                ) || kind.starts_with("sent-")
                    || kind.starts_with("long-")
                    || kind.starts_with("chat-daily")
                    || kind.starts_with("fuzzy-on-")
                    || kind == "typo"
                {
                    let mut total_edits = 0usize;
                    let mut total_chars = 0usize;
                    for (it, r) in items.iter().zip(&rows) {
                        let top1 = r
                            .get(3)
                            .filter(|s| !s.is_empty())
                            .and_then(|s| s.split('|').next())
                            .unwrap_or("");
                        let tc: Vec<char> = it[2].chars().collect();
                        let pc: Vec<char> = top1.chars().collect();
                        total_edits += edit_distance(&tc, &pc);
                        total_chars += tc.len();
                    }
                    if total_chars > 0 {
                        let cer = py_round(100.0 * total_edits as f64 / total_chars as f64, 2);
                        m.push(("cer".to_owned(), JsonOut::Float(cer)));
                    }
                }

                // Word accuracy on clause sets
                if (kind.starts_with("sent-")
                    || kind.starts_with("long-")
                    || kind.starts_with("chat-daily"))
                    && !kind.contains("typo")
                {
                    let mut total = 0usize;
                    let mut right = 0usize;
                    for (it, r) in items.iter().zip(&rows) {
                        let top1 = r
                            .get(3)
                            .filter(|s| !s.is_empty())
                            .and_then(|s| s.split('|').next())
                            .unwrap_or("");
                        let words: Vec<&str> = match it.get(3) {
                            Some(s) if !s.is_empty() => s.split(' ').collect(),
                            _ => vec![it[2].as_str()],
                        };
                        total += words.len();
                        right += words_right(&it[2], &words, top1);
                    }
                    if total > 0 {
                        m.push(("words".to_owned(), JsonOut::Float(pct(right, total))));
                    }
                }

                // Sub-kind breakdown
                if matches!(
                    role,
                    "typo"
                        | "abbr"
                        | "spoken"
                        | "three_syl"
                        | "ninekey"
                        | "touch_slips"
                        | "multi_slip"
                        | "slip_archetypes"
                        | "mixed_abbr"
                ) || matches!(
                    kind,
                    "typo"
                        | "abbr-chat"
                        | "abbr-news"
                        | "chat-spoken"
                        | "three-syl"
                        | "ninekey-chat"
                ) {
                    let mut kinds: BTreeMap<String, Vec<bool>> = BTreeMap::new();
                    for (it, &r) in items.iter().zip(&ranks) {
                        let raw_k = it
                            .get(3)
                            .filter(|s| !s.is_empty())
                            .map(String::as_str)
                            .unwrap_or("other");
                        let k = if let Some(kv) =
                            raw_k.split(';').find_map(|tok| tok.strip_prefix("kind="))
                        {
                            kv.to_owned()
                        } else if let Some(sv) =
                            raw_k.split(';').find_map(|tok| tok.strip_prefix("slips="))
                        {
                            format!("slips_{}", sv)
                        } else if raw_k.contains('+') {
                            "two".to_owned()
                        } else {
                            raw_k.split(' ').next().unwrap_or("other").to_owned()
                        };
                        kinds.entry(k).or_default().push(r == 0);
                    }
                    if kinds.len() > 1 {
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
                }

                // Frequency-stratified & length-stratified slices
                if let Some(dw) = dict_words {
                    if matches!(
                        kind,
                        "chat-daily"
                            | "sent-chat"
                            | "compounds-in-phrase"
                            | "compounds-in-phrase-fz"
                            | "fuzzy-on-exact"
                            | "fuzzy-on-exact-all"
                    ) {
                        let mut freq_top5k = Vec::new();
                        let mut freq_mid = Vec::new();
                        let mut freq_tail13 = Vec::new();
                        let mut freq_tail15 = Vec::new();
                        let mut freq_none = Vec::new();
                        let mut len_2_4 = Vec::new();
                        let mut len_5_8 = Vec::new();
                        let mut len_9p = Vec::new();

                        for (it, &r) in items.iter().zip(&ranks) {
                            let tgt = it[2].as_str();
                            let note_words: Vec<&str> = match it.get(3) {
                                Some(s) if !s.is_empty() => s.split(' ').collect(),
                                _ => vec![tgt],
                            };
                            match min_compound_u(&note_words, dw) {
                                None => freq_none.push(r),
                                Some(u) if u >= -10.95 => freq_top5k.push(r),
                                Some(u) if u >= -13.0 => freq_mid.push(r),
                                Some(u) => {
                                    freq_tail13.push(r);
                                    if u < -15.0 {
                                        freq_tail15.push(r);
                                    }
                                }
                            }
                            let l = tgt.chars().count();
                            if l <= 4 {
                                len_2_4.push(r);
                            } else if l <= 8 {
                                len_5_8.push(r);
                            } else {
                                len_9p.push(r);
                            }
                        }

                        let mut by_freq = JsonOut::obj();
                        for (bk, v) in [
                            ("top5k", freq_top5k),
                            ("mid", freq_mid),
                            ("tail13", freq_tail13),
                            ("tail15", freq_tail15),
                            ("none", freq_none),
                        ] {
                            if !v.is_empty() {
                                by_freq.push((
                                    bk.to_owned(),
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
                                                v.iter().filter(|&&x| (0..3).contains(&x)).count(),
                                                v.len(),
                                            )),
                                        ),
                                    ]),
                                ));
                            }
                        }
                        m.push(("by_freq".to_owned(), JsonOut::Obj(by_freq)));

                        let mut by_len = JsonOut::obj();
                        for (lk, v) in [("2-4", len_2_4), ("5-8", len_5_8), ("9+", len_9p)] {
                            if !v.is_empty() {
                                by_len.push((
                                    lk.to_owned(),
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
                                                v.iter().filter(|&&x| (0..3).contains(&x)).count(),
                                                v.len(),
                                            )),
                                        ),
                                    ]),
                                ));
                            }
                        }
                        m.push(("by_len".to_owned(), JsonOut::Obj(by_len)));
                    }
                }

                // Context-length bin breakdown for ctx-long
                if role == "ctx_long" || kind == "ctx-long" {
                    let mut ctx_b: BTreeMap<String, Vec<i64>> = BTreeMap::new();
                    for (it, &r) in items.iter().zip(&ranks) {
                        let note = it.get(3).map(String::as_str).unwrap_or("");
                        let bname = note
                            .split(';')
                            .find_map(|tok| tok.strip_prefix("bin="))
                            .unwrap_or("other");
                        ctx_b.entry(bname.to_owned()).or_default().push(r);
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
                                                            .filter(|&&x| (0..6).contains(&x))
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

                // Per-tag breakdown for ctx-disambig
                if role == "ctx_disambig" || kind == "ctx-disambig" {
                    let mut tag_b: BTreeMap<String, Vec<i64>> = BTreeMap::new();
                    for (it, &r) in items.iter().zip(&ranks) {
                        let note = it.get(3).map(String::as_str).unwrap_or("");
                        let tname = note
                            .split(';')
                            .find_map(|tok| tok.strip_prefix("tag="))
                            .unwrap_or("other");
                        tag_b.entry(tname.to_owned()).or_default().push(r);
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
                                                            .filter(|&&x| (0..6).contains(&x))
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
            }

            let keys_path = out.join(format!("{}.keys", fname));
            let keys_text = fs::read_to_string(&keys_path)
                .map_err(|e| format!("{}: {}", keys_path.display(), e))?;
            let times: Vec<&str> = keys_text.lines().collect();
            if let Some(last) = times.last() {
                if let Some(tok) = last.split_whitespace().nth(1) {
                    if let Ok(v) = tok.parse::<i64>() {
                        rss = rss.max(v);
                    }
                }
            }
            let set_times: Vec<f64> = times[..times.len().saturating_sub(1)]
                .iter()
                .filter_map(|t| t.parse::<f64>().ok())
                .collect();
            let is_next = role == "next" || kind.starts_with("next-");
            if kind == "ctx-disambig" || kind == "ctx-next-multiturn" {
                m.push((
                    if is_next { "next_ms" } else { "key_ms" }.to_owned(),
                    JsonOut::Arr(vec![
                        JsonOut::Float(percentile(&set_times, 0.5)),
                        JsonOut::Float(percentile(&set_times, 0.95)),
                    ]),
                ));
            } else if is_next {
                nxt_t.extend_from_slice(&set_times);
            } else {
                keys_t.extend_from_slice(&set_times);
            }
            let async_path = out.join(format!("{}.async.json", fname));
            if async_path.is_file() {
                let av = read_json(&async_path)?;
                if let Some(aobj) = av.as_object() {
                    let mut am = JsonOut::obj();
                    for (ak, aval) in aobj {
                        if let Some(fv) = aval.as_f64() {
                            am.push((ak.clone(), JsonOut::Float(py_round(fv, 2))));
                        } else if let Some(iv) = aval.as_i64() {
                            am.push((ak.clone(), JsonOut::Int(iv)));
                        }
                    }
                    if !am.is_empty() {
                        m.push(("async_metrics".to_owned(), JsonOut::Obj(am)));
                    }
                }
            }
            s_obj.push((name.to_owned(), JsonOut::Obj(m)));
        }
        s_obj.push((
            "key_ms".to_owned(),
            JsonOut::Arr(vec![
                JsonOut::Float(percentile(&keys_t, 0.5)),
                JsonOut::Float(percentile(&keys_t, 0.95)),
            ]),
        ));
        s_obj.push((
            "next_ms".to_owned(),
            JsonOut::Arr(vec![
                JsonOut::Float(percentile(&nxt_t, 0.5)),
                JsonOut::Float(percentile(&nxt_t, 0.95)),
            ]),
        ));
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
        let ra: Vec<String> = fs::read_to_string(da.join(name))
            .map_err(|e| e.to_string())?
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        let rb: Vec<String> = fs::read_to_string(db.join(name))
            .map_err(|e| e.to_string())?
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        for (i, (x, y)) in ra.iter().zip(&rb).enumerate() {
            if x != y {
                diff.push(format!("{} item {}", name, i));
            }
        }
        if ra.len() != rb.len() {
            diff.push(format!("{}: {} vs {} items", name, ra.len(), rb.len()));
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
            let ka = st_a.get("key_ms").and_then(Value::as_array);
            let kb = sb
                .get(st)
                .and_then(|v| v.get("key_ms"))
                .and_then(Value::as_array);
            if let (Some(ka), Some(kb)) = (ka, kb) {
                for (p, (x, y)) in [("p50", (0usize, 0usize)), ("p95", (1, 1))] {
                    let vx = ka.get(x).and_then(Value::as_f64).unwrap_or(0.0);
                    let vy = kb.get(y).and_then(Value::as_f64).unwrap_or(0.0);
                    if (vx - vy).abs() > 0.25 * vx.max(vy) {
                        return Ok((
                            format!(
                                "{}: per-key {} {} vs {} ms\n",
                                st,
                                p,
                                py_float(vx),
                                py_float(vy)
                            ),
                            1,
                        ));
                    }
                }
            }
        }
    }

    Ok((
        "every item's results equal, per-key p50 and p95 within 25 %\n".to_owned(),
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
    let a = read_json(a_path)?;
    let b = read_json(b_path)?;
    let stack_labels: HashMap<&str, &str> = STACKS.iter().copied().collect();
    let stacks: Vec<&str> = STACKS
        .iter()
        .map(|&(s, _)| s)
        .filter(|&s| a.get(s).is_some())
        .collect();
    let mut rows: Vec<String> = Vec::new();
    let has = |nm: &str| stacks.iter().all(|&s| a[s].get(nm).is_some());
    let mut push_row = |label: String, f: &dyn Fn(&str) -> String| {
        let cells: Vec<String> = stacks.iter().map(|&s| f(s)).collect();
        rows.push(format!("| {} | {} |", label, cells.join(" | ")));
    };

    if has("chat-daily") {
        let n = vi(&a[stacks[0]]["chat-daily"], "items");
        push_row(
            format!(
                "**[T1]** Everyday WeChat chat top-1 / top-3 (`chat-daily`, {})",
                n
            ),
            &|s| {
                let m = &a[s]["chat-daily"];
                format!(
                    "{} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3"))
                )
            },
        );
        if let Some(t13) = a[stacks[0]]["chat-daily"]
            .get("by_freq")
            .and_then(|x| x.get("tail13"))
        {
            let nt = vi(t13, "n");
            push_row(
                format!("… `chat-daily` tail `u < -13` top-1 / top-3 ({})", nt),
                &|s| {
                    let t = &a[s]["chat-daily"]["by_freq"]["tail13"];
                    format!(
                        "{} / {} %",
                        py_float(vf(t, "top1")),
                        py_float(vf(t, "top3"))
                    )
                },
            );
        }
        push_row(
            "… `chat-daily` hijack / clone-clutter / page1-clutter / wrong-len / CER".to_owned(),
            &|s| {
                let m = &a[s]["chat-daily"];
                format!(
                    "{} / {} / {} / {} / {} %",
                    py_float(vf(m, "hijack_rate")),
                    py_float(vf(m, "clone_clutter")),
                    py_float(vf(m, "page1_clutter")),
                    py_float(vf(m, "wrong_len")),
                    py_float(vf(m, "cer"))
                )
            },
        );
    }

    if has("touch-spatial-exact") {
        let n = vi(&a[stacks[0]]["touch-spatial-exact"], "items");
        push_row(
            format!(
                "**[T1]** Phone spatial exact top-1 / top-3 / page1-clutter / CER (`touch-spatial-exact`, {})",
                n
            ),
            &|s| {
                let m = &a[s]["touch-spatial-exact"];
                format!(
                    "{} / {} / {} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3")),
                    py_float(vf(m, "page1_clutter")),
                    py_float(vf(m, "cer"))
                )
            },
        );
    }

    if has("chat-spoken") {
        let n = vi(&a[stacks[0]]["chat-spoken"], "items");
        push_row(
            format!(
                "**[T1]** Spoken split-个 & context homophones top-1 / top-3 (`chat-spoken`, {})",
                n
            ),
            &|s| {
                let m = &a[s]["chat-spoken"];
                format!(
                    "{} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3"))
                )
            },
        );
    }

    for src in ["chat", "news"] {
        let nm = format!("sent-{}", src);
        if !has(&nm) {
            continue;
        }
        let n = vi(&a[stacks[0]][&nm], "items");
        push_row(
            format!("**[T1]** Clean sentence top-1 / words (`{}`, {})", nm, n),
            &|s| {
                let m = &a[s][&nm];
                format!(
                    "{} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "words"))
                )
            },
        );
        if src == "chat" {
            if let Some(t13) = a[stacks[0]][&nm]
                .get("by_freq")
                .and_then(|x| x.get("tail13"))
            {
                let nt = vi(t13, "n");
                push_row(
                    format!("… `sent-chat` tail `u < -13` top-1 / top-3 ({})", nt),
                    &|s| {
                        let t = &a[s][&nm]["by_freq"]["tail13"];
                        format!(
                            "{} / {} %",
                            py_float(vf(t, "top1")),
                            py_float(vf(t, "top3"))
                        )
                    },
                );
            }
        }
    }

    for src in ["chat", "news"] {
        let nm = format!("long-{}", src);
        if has(&nm) {
            let n = vi(&a[stacks[0]][&nm], "items");
            push_row(
                format!("**[T1]** Long clause top-1 / short (`{}`, {})", nm, n),
                &|s| {
                    let m = &a[s][&nm];
                    format!(
                        "{} / {} %",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "short"))
                    )
                },
            );
        }
    }

    for (nm, label) in [
        (
            "compounds-in-phrase",
            "**[T2]** Tail compounds in phrase, fuzzy OFF (top-1 / top-3 / page-1)",
        ),
        (
            "compounds-in-phrase-fz",
            "**[T2]** Tail compounds in phrase, fuzzy=4095 (top-1 / top-3 / page-1)",
        ),
        (
            "exact-protect",
            "**[T2]** Unified exact-protect, fuzzy OFF (top-1 / top-3 / page-1)",
        ),
        (
            "three-syl",
            "**[T2]** 3-syllable 1+2 / 2+1 / word3 (top-1 / top-3 / page-1)",
        ),
    ] {
        if has(nm) {
            let n = vi(&a[stacks[0]][nm], "items");
            push_row(format!("{} (`{}`, {})", label, nm, n), &|s| {
                let m = &a[s][nm];
                format!(
                    "{} / {} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3")),
                    py_float(vf(m, "page1"))
                )
            });
        }
    }

    if has("rare-exact-recall") {
        let n = vi(&a[stacks[0]]["rare-exact-recall"], "items");
        push_row(
            format!(
                "**[T2]** Rare exact deep recall top-6 / top-32 / top-128 / miss-128 (`rare-exact-recall`, {})",
                n
            ),
            &|s| {
                let m = &a[s]["rare-exact-recall"];
                format!(
                    "{} / {} / {} % (miss {})",
                    py_float(vf(m, "top6")),
                    py_float(vf(m, "top32")),
                    py_float(vf(m, "top128")),
                    vi(m, "miss_128")
                )
            },
        );
    }

    for (nm, label) in [
        (
            "fuzzy-on-chat",
            "**[T3]** Fuzzy chat, Southern fuzzy=903 (top-1 / top-3)",
        ),
        (
            "fuzzy-on-news",
            "**[T3]** Fuzzy news, Southern fuzzy=903 (top-1 / top-3)",
        ),
        (
            "fuzzy-on-exact",
            "**[T3]** Clean exact sentences under fuzzy=903 (top-1 / top-3)",
        ),
        (
            "fuzzy-on-exact-all",
            "**[T3]** Clean exact sentences under fuzzy=4095 (top-1 / top-3)",
        ),
        (
            "fuzzy-exact",
            "**[T3]** Hybrid fuzzy=4095 balance + l/n,f/h,r/l,k/g (top-1 / top-3)",
        ),
    ] {
        if has(nm) {
            let n = vi(&a[stacks[0]][nm], "items");
            push_row(format!("{} (`{}`, {})", label, nm, n), &|s| {
                let m = &a[s][nm];
                format!(
                    "{} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3"))
                )
            });
        }
    }

    if has("typo") {
        let n = vi(&a[stacks[0]]["typo"], "items");
        push_row(
            format!(
                "**[T4]** Phone touch typos top-1 / top-3 / page-1 (`typo`, touch=1, {})",
                n
            ),
            &|s| {
                let m = &a[s]["typo"];
                format!(
                    "{} / {} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3")),
                    py_float(vf(m, "page1"))
                )
            },
        );
        if let Some(obj) = a[stacks[0]]["typo"]
            .get("top1_by_kind")
            .and_then(Value::as_object)
        {
            for k in obj.keys() {
                push_row(format!("… `typo` first, {}", k), &|s| {
                    format!("{} %", py_float(vf(&a[s]["typo"]["top1_by_kind"], k)))
                });
            }
        }
    }

    for (nm, label) in [
        (
            "touch-spatial-slips",
            "**[T4]** Phone spatial slips top-1 / top-3 / CER",
        ),
        (
            "multi-slip-phrase",
            "**[T4]** Multi-slip phrases (2-3 slips) top-1 / top-3 / CER",
        ),
        (
            "slip-archetypes",
            "**[T4]** Slip archetypes (brush/cross/intra + nasal_g fuzzy-off diagnostic) top-1 / top-3 / CER",
        ),
        (
            "mixed-abbr-apostrophe",
            "**[T4]** Mixed abbr & apostrophe top-1 / top-3 / CER",
        ),
    ] {
        if has(nm) {
            let n = vi(&a[stacks[0]][nm], "items");
            push_row(format!("{} (`{}`, {})", label, nm, n), &|s| {
                let m = &a[s][nm];
                format!(
                    "{} / {} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3")),
                    py_float(vf(m, "cer"))
                )
            });
        }
    }

    if has("progressive-ux") {
        let n = vi(&a[stacks[0]]["progressive-ux"], "items");
        push_row(
            format!(
                "**[T4]** Progressive interactive UX pass / mean-churn (`progressive-ux`, {})",
                n
            ),
            &|s| {
                let im = &a[s]["progressive-ux"]["interactive_metrics"];
                format!(
                    "{} % (churn {})",
                    py_float(vf(im, "pass_rate")),
                    py_float(vf(im, "mean_churn"))
                )
            },
        );
    }

    if has("slips-pc") {
        let n = vi(&a[stacks[0]]["slips-pc"], "items");
        push_row(
            format!(
                "**[T4]** PC ANSI slips top-1 / page-1 (`slips-pc`, touch=0, {})",
                n
            ),
            &|s| {
                let m = &a[s]["slips-pc"];
                format!(
                    "{} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "page1"))
                )
            },
        );
    }

    for src in ["chat", "news"] {
        let nm = format!("long-typo-{}", src);
        if has(&nm) {
            let n = vi(&a[stacks[0]][&nm], "items");
            push_row(
                format!("**[T4]** Long typo top-1 / top-3 / short (`{}`, {})", nm, n),
                &|s| {
                    let m = &a[s][&nm];
                    format!(
                        "{} / {} / {} %",
                        py_float(vf(m, "top1")),
                        py_float(vf(m, "top3")),
                        py_float(vf(m, "short"))
                    )
                },
            );
        }
    }

    for (kind, what) in [
        ("abbr", "abbreviated + ch/sh"),
        ("partial", "last syllable abbreviated"),
    ] {
        for src in ["chat", "news"] {
            let nm = format!("{}-{}", kind, src);
            if has(&nm) {
                let n = vi(&a[stacks[0]][&nm], "items");
                push_row(
                    format!("**[T4]** Word {} top-1 / top-3 (`{}`, {})", what, nm, n),
                    &|s| {
                        let m = &a[s][&nm];
                        format!(
                            "{} / {} %",
                            py_float(vf(m, "top1")),
                            py_float(vf(m, "top3"))
                        )
                    },
                );
            }
        }
    }

    for src in ["chat", "news"] {
        let nm = format!("next-{}", src);
        if has(&nm) {
            let n = vi(&a[stacks[0]][&nm], "items");
            push_row(
                format!("**[T4]** Next word top-3 (`{}`, {})", nm, n),
                &|s| format!("{} %", py_float(vf(&a[s][&nm], "top3"))),
            );
        }
    }

    if has("ninekey-chat") {
        let n = vi(&a[stacks[0]]["ninekey-chat"], "items");
        push_row(
            format!(
                "**[T4]** 9-key (T9) chat top-1 / top-3 / page-1 (`ninekey-chat`, {})",
                n
            ),
            &|s| {
                let m = &a[s]["ninekey-chat"];
                format!(
                    "{} / {} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3")),
                    py_float(vf(m, "page1"))
                )
            },
        );
    }

    if has("user-learn") {
        let sm0 = &a[stacks[0]]["user-learn"]["session_metrics"];
        push_row(
            format!(
                "**[T4]** UserStore sessions: recall / antipoison / forget (`user-learn`, {}/{}/{})",
                vi(sm0, "recall_n"),
                vi(sm0, "antipoison_n"),
                vi(sm0, "forget_n")
            ),
            &|s| {
                let sm = &a[s]["user-learn"]["session_metrics"];
                format!(
                    "{} / {} / {} %",
                    py_float(vf(sm, "recall_top1")),
                    py_float(vf(sm, "antipoison_clean")),
                    py_float(vf(sm, "forget_clean"))
                )
            },
        );
    }

    if has("ctx-long") {
        let n = vi(&a[stacks[0]]["ctx-long"], "items");
        push_row(
            format!(
                "**[T4]** Long-context top-1 / top-3 / page-1 (`ctx-long`, {})",
                n
            ),
            &|s| {
                let m = &a[s]["ctx-long"];
                format!(
                    "{} / {} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3")),
                    py_float(vf(m, "page1"))
                )
            },
        );
        if let Some(obj) = a[stacks[0]]["ctx-long"]
            .get("by_ctx_bin")
            .and_then(Value::as_object)
        {
            for (bk, bv) in obj {
                let nb = vi(bv, "n");
                push_row(
                    format!("… `ctx-long` [{} chars] top-1 / top-3 ({})", bk, nb),
                    &|s| {
                        let m = &a[s]["ctx-long"]["by_ctx_bin"][bk];
                        format!(
                            "{} / {} %",
                            py_float(vf(m, "top1")),
                            py_float(vf(m, "top3"))
                        )
                    },
                );
            }
        }
    }

    if has("ctx-multiturn") {
        let mm0 = &a[stacks[0]]["ctx-multiturn"]["multiturn_metrics"];
        push_row(
            format!(
                "**[T4]** Multi-turn sessions: turn / entity (learned vs cold) / forget (`ctx-multiturn`, {}/{}/{})",
                vi(mm0, "turn_n"),
                vi(mm0, "entity_n"),
                vi(mm0, "forget_n")
            ),
            &|s| {
                let mm = &a[s]["ctx-multiturn"]["multiturn_metrics"];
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
            },
        );
    }

    if has("ctx-disambig") {
        let n = vi(&a[stacks[0]]["ctx-disambig"], "items");
        push_row(
            format!(
                "**[T4]** Context disambiguation top-1 / top-3 / page-1 (`ctx-disambig`, {})",
                n
            ),
            &|s| {
                let m = &a[s]["ctx-disambig"];
                format!(
                    "{} / {} / {} %",
                    py_float(vf(m, "top1")),
                    py_float(vf(m, "top3")),
                    py_float(vf(m, "page1"))
                )
            },
        );
        if let Some(obj) = a[stacks[0]]["ctx-disambig"]
            .get("by_tag")
            .and_then(Value::as_object)
        {
            for (tk, tv) in obj {
                let nt = vi(tv, "n");
                push_row(
                    format!("… `ctx-disambig` [{}] top-1 / top-3 ({})", tk, nt),
                    &|s| {
                        let m = &a[s]["ctx-disambig"]["by_tag"][tk];
                        format!(
                            "{} / {} %",
                            py_float(vf(m, "top1")),
                            py_float(vf(m, "top3"))
                        )
                    },
                );
            }
        }
    }

    if has("ctx-next-multiturn") {
        let n = vi(&a[stacks[0]]["ctx-next-multiturn"], "items");
        push_row(
            format!(
                "**[T4]** Multi-turn next word top-3 (`ctx-next-multiturn`, {})",
                n
            ),
            &|s| format!("{} %", py_float(vf(&a[s]["ctx-next-multiturn"], "top3"))),
        );
    }

    push_row(
        "Per key, ms p50 / p95 (run 2 in brackets)".to_owned(),
        &|s| {
            let ka = &a[s]["key_ms"];
            let kb = &b[s]["key_ms"];
            format!(
                "{} / {} ({} / {})",
                py_float(ka[0].as_f64().unwrap_or(0.0)),
                py_float(ka[1].as_f64().unwrap_or(0.0)),
                py_float(kb[0].as_f64().unwrap_or(0.0)),
                py_float(kb[1].as_f64().unwrap_or(0.0))
            )
        },
    );
    push_row("Per next-word prediction, ms p50 / p95".to_owned(), &|s| {
        let na = &a[s]["next_ms"];
        format!(
            "{} / {}",
            py_float(na[0].as_f64().unwrap_or(0.0)),
            py_float(na[1].as_f64().unwrap_or(0.0))
        )
    });
    push_row("Peak RSS of the process".to_owned(), &|s| {
        format!("{} MB", vi(&a[s], "rss_mb"))
    });

    let head = format!(
        "| Measure (set, items) | {} |",
        stacks
            .iter()
            .map(|s| stack_labels[s])
            .collect::<Vec<_>>()
            .join(" | ")
    );
    let sep = format!("|---|{}", "---|".repeat(stacks.len()));
    let mut out = String::new();
    let _ = writeln!(out, "{}", head);
    let _ = writeln!(out, "{}", sep);
    for r in rows {
        let _ = writeln!(out, "{}", r);
    }
    Ok(out)
}

const ABSOLUTE_FLOORS: &[(&str, &[(&str, f64)])] = &[
    ("chat-spoken", &[("top1", 84.0), ("top3", 95.0)]),
    (
        "compounds-in-phrase",
        &[("top1", 50.0), ("top3", 60.0), ("page1", 62.0)],
    ),
    (
        "compounds-in-phrase-fz",
        &[("top1", 48.0), ("top3", 56.0), ("page1", 58.0)],
    ),
    (
        "exact-protect",
        &[("top1", 82.0), ("top3", 90.0), ("page1", 95.0)],
    ),
    (
        "three-syl",
        &[("top1", 85.0), ("top3", 90.0), ("page1", 95.0)],
    ),
    ("fuzzy-on-exact", &[("top1", 76.0), ("top3", 85.0)]),
    ("fuzzy-on-exact-all", &[("top1", 76.0), ("top3", 85.0)]),
    ("ninekey-chat", &[("top1", 65.0), ("top3", 78.0)]),
];

fn bar_one(
    path: &Path,
    summary: &Value,
    stack: &str,
    base_stack: &str,
    prefix: &str,
    out: &mut String,
) -> bool {
    let (Some(ours), Some(base)) = (summary.get(stack), summary.get(base_stack)) else {
        let _ = writeln!(
            out,
            "FAIL {}missing stack in summary: need {} and {}",
            prefix,
            py_repr(stack),
            py_repr(base_stack)
        );
        return false;
    };
    let here = zh_dir();
    let sets_dir = here.join("sets");
    let (manifest, by_name) = load_manifest(&sets_dir.join("manifest.tsv"));
    let mut checks: Vec<(String, f64, f64, f64)> = Vec::new();

    for entry in &manifest {
        let name = entry.name.as_str();
        let role = entry.role.as_str();
        if ours.get(name).is_none() {
            let _ = writeln!(
                out,
                "FAIL {}missing set {} in summary",
                prefix,
                py_repr(name)
            );
            return false;
        }
        if base.get(name).is_none() {
            if matches!(
                role,
                "ctx_long"
                    | "multiturn"
                    | "ctx_disambig"
                    | "touch_exact"
                    | "touch_slips"
                    | "multi_slip"
                    | "slip_archetypes"
                    | "rare_recall"
                    | "mixed_abbr"
                    | "interactive"
            ) || name == "ctx-next-multiturn"
            {
                continue;
            }
            let _ = writeln!(
                out,
                "FAIL {}missing set {} in summary",
                prefix,
                py_repr(name)
            );
            return false;
        }
        let tol = entry.bar_tol;
        if role == "next" {
            checks.push((
                format!(
                    "{}{} top3 >= {} - {}",
                    prefix,
                    name,
                    base_stack,
                    py_float(tol)
                ),
                vf(&ours[name], "top3"),
                vf(&base[name], "top3") - tol,
                1.0,
            ));
        } else if role == "session" {
            let os_m = &ours[name]["session_metrics"];
            let bs_m = &base[name]["session_metrics"];
            for k in ["recall_top1", "antipoison_clean", "typo_learn_top1"] {
                checks.push((
                    format!(
                        "{}{} {} >= {} - {}",
                        prefix,
                        name,
                        k,
                        base_stack,
                        py_float(tol)
                    ),
                    vf(os_m, k),
                    vf(bs_m, k) - tol,
                    1.0,
                ));
            }
        } else if role == "interactive" {
            let oi = &ours[name]["interactive_metrics"];
            let bi = &base[name]["interactive_metrics"];
            checks.push((
                format!(
                    "{}{} pass_rate >= {} - {}",
                    prefix,
                    name,
                    base_stack,
                    py_float(tol)
                ),
                vf(oi, "pass_rate"),
                vf(bi, "pass_rate") - tol,
                1.0,
            ));
        } else if role == "rare_recall" {
            for k in ["top6", "top32", "top128"] {
                checks.push((
                    format!(
                        "{}{} {} >= {} - {}",
                        prefix,
                        name,
                        k,
                        base_stack,
                        py_float(tol)
                    ),
                    vf(&ours[name], k),
                    vf(&base[name], k) - tol,
                    1.0,
                ));
            }
        } else {
            for k in ["top1", "top3"] {
                checks.push((
                    format!(
                        "{}{} {} >= {} - {}",
                        prefix,
                        name,
                        k,
                        base_stack,
                        py_float(tol)
                    ),
                    vf(&ours[name], k),
                    vf(&base[name], k) - tol,
                    1.0,
                ));
            }
        }
    }

    for name in ["chat-daily", "sent-chat"] {
        if let (Some(ot), Some(bt)) = (
            ours.get(name)
                .and_then(|x| x.get("by_freq"))
                .and_then(|x| x.get("tail13")),
            base.get(name)
                .and_then(|x| x.get("by_freq"))
                .and_then(|x| x.get("tail13")),
        ) {
            checks.push((
                format!("{}{}[u<-13] top1 >= {} - 2.0", prefix, name, base_stack),
                vf(ot, "top1"),
                vf(bt, "top1") - 2.0,
                1.0,
            ));
        }
    }

    for name in [
        "chat-daily",
        "sent-chat",
        "compounds-in-phrase",
        "touch-spatial-exact",
    ] {
        let (Some(om), Some(bm)) = (ours.get(name), base.get(name)) else {
            continue;
        };
        for (metric, delta) in [
            ("hijack_rate", 1.0),
            ("clone_clutter", 1.5),
            ("page1_clutter", 1.5),
            ("wrong_len", 1.0),
        ] {
            if om.get(metric).is_some() && bm.get(metric).is_some() {
                checks.push((
                    format!(
                        "{}{} {} <= {} + {}",
                        prefix,
                        name,
                        metric,
                        base_stack,
                        py_float(delta)
                    ),
                    vf(om, metric),
                    py_round(vf(bm, metric) + delta, 2),
                    -1.0,
                ));
            }
        }
    }

    for k in ["key_ms", "next_ms"] {
        let ov = ours[k][1].as_f64().unwrap_or(0.0);
        let bv = base[k][1].as_f64().unwrap_or(0.0);
        checks.push((
            format!(
                "{}{} p95 <= {} x {}",
                prefix,
                k,
                base_stack,
                py_float(BAR_TIME)
            ),
            ov,
            py_round(bv * BAR_TIME, 2),
            -1.0,
        ));
    }

    let mut ok = true;
    for (name, value, limit, sign) in &checks {
        let passed = (*value - *limit) * *sign >= 0.0;
        ok &= passed;
        let _ = writeln!(
            out,
            "{} {}: {} (bar {})",
            if passed { "PASS" } else { "FAIL" },
            name,
            py_float(*value),
            py_float(py_round(*limit, 2))
        );
    }

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    type TsvRows = Vec<Vec<String>>;
    let load_set_rows = |run_name: &str| -> Option<(TsvRows, TsvRows)> {
        let (it_path, _) = resolve_set_path(&sets_dir, run_name, &by_name);
        let r_path = parent.join(format!("{}.{}.tsv", stack, run_name));
        if !it_path.exists() || !r_path.exists() {
            return None;
        }
        Some((
            read_nonempty_tsv(&it_path).ok()?,
            read_nonempty_tsv(&r_path).ok()?,
        ))
    };

    let sc = load_set_rows("sent-chat");
    let fz = load_set_rows("fuzzy-on-chat");
    let ty = load_set_rows("typo");
    if let Ok(rep_text) = fs::read_to_string(here.join("reported.tsv")) {
        for line in rep_text.lines().filter(|l| !l.trim().is_empty()) {
            let fields: Vec<&str> = line.split('\t').collect();
            let context = fields[0];
            let text = fields[1];
            let keys = fields.get(2).copied().filter(|s| !s.is_empty());
            let flag = fields.get(3).copied().unwrap_or("");
            let tracked = flag == "track";
            let is_fz = flag.starts_with("fuzzy=");
            let is_typo = flag == "typo";
            let target_set = if is_fz {
                "fuzzy-on-chat"
            } else if is_typo {
                "typo"
            } else {
                "sent-chat"
            };
            let pair = if is_fz {
                &fz
            } else if is_typo {
                &ty
            } else {
                &sc
            };
            let found = pair.as_ref().and_then(|(it_list, r_list)| {
                it_list.iter().zip(r_list).find_map(|(i, r)| {
                    if i[0] == context && i[2] == text && keys.is_none_or(|k| i[1] == k) {
                        Some(r)
                    } else {
                        None
                    }
                })
            });
            let ctx_prefix = if context.is_empty() {
                String::new()
            } else {
                format!("{} | ", context)
            };
            let Some(row) = found else {
                ok = false;
                let key_part = keys.map(|k| format!("{} → ", k)).unwrap_or_default();
                let _ = writeln!(
                    out,
                    "FAIL {}reported {}{}{} not in {}",
                    prefix, ctx_prefix, key_part, text, target_set
                );
                continue;
            };
            let passed = row[0] == "0";
            let cands = row.get(3).map(String::as_str).unwrap_or("");
            if tracked {
                let status = if passed { "PASS" } else { "INFO" };
                let _ = writeln!(
                    out,
                    "{} {}tracked[{}] {}{} → {} (rank {}): {}",
                    status, prefix, target_set, ctx_prefix, row[1], text, row[0], cands
                );
            } else {
                ok &= passed;
                let _ = writeln!(
                    out,
                    "{} {}reported[{}] {}{} → {} first: {}",
                    if passed { "PASS" } else { "FAIL" },
                    prefix,
                    target_set,
                    ctx_prefix,
                    row[1],
                    text,
                    cands
                );
            }
        }
    }

    if let Some((ep_items, ep_rows)) = load_set_rows("exact-protect") {
        let mut hijacks_page1 = Vec::new();
        for (it, r) in ep_items.iter().zip(&ep_rows) {
            let note = it.get(3).map(String::as_str).unwrap_or("");
            if let Some(rest) = note.strip_prefix("no_hijack=") {
                let cands_raw = r.get(3).map(String::as_str).unwrap_or("");
                let cands: Vec<&str> = if cands_raw.is_empty() {
                    Vec::new()
                } else {
                    cands_raw.split('|').collect()
                };
                // Check ALL of page 1 (slots #1..#6), not just top-3.
                let page1 = &cands[..cands.len().min(6)];
                for bad in rest.split(',') {
                    if page1.contains(&bad) {
                        hijacks_page1.push(format!("{}→{} (got {})", it[1], bad, cands_raw));
                    }
                }
            }
        }
        let ep = &ours["exact-protect"];
        let our_hijack = vf(ep, "hijack_rate");
        let base_hijack_opt = base
            .get("exact-protect")
            .and_then(|b| b.get("hijack_rate"))
            .and_then(Value::as_f64);
        let hijack_limit = match base_hijack_opt {
            Some(bh) if bh > 0.0 => py_round(bh + 0.5, 2),
            Some(_) => 0.0,
            None => 0.0,
        };
        let hijack_ok = if hijack_limit == 0.0 {
            hijacks_page1.is_empty()
        } else {
            our_hijack <= hijack_limit
        };
        let fl_top1 = 82.0;
        let fl_top3 = 90.0;
        let fl_page1 = 95.0;
        let passed = hijack_ok
            && vf(ep, "top1") >= fl_top1
            && vf(ep, "top3") >= fl_top3
            && vf(ep, "page1") >= fl_page1;
        ok &= passed;
        let detail = if !hijack_ok && !hijacks_page1.is_empty() {
            format!(
                "hijack={} (limit {}); {}",
                py_float(our_hijack),
                py_float(hijack_limit),
                hijacks_page1[..hijacks_page1.len().min(5)].join(", ")
            )
        } else {
            format!(
                "top1={} top3={} page1={} page1_hijack={}% (limit {}%)",
                py_float(vf(ep, "top1")),
                py_float(vf(ep, "top3")),
                py_float(vf(ep, "page1")),
                py_float(our_hijack),
                py_float(hijack_limit),
            )
        };
        let _ = writeln!(
            out,
            "{} {}exact-protect guard (page-1 hijack<={}%, top1>={}, top3>={}, page1>={}): {}",
            if passed { "PASS" } else { "FAIL" },
            prefix,
            py_float(hijack_limit),
            py_float(fl_top1),
            py_float(fl_top3),
            py_float(fl_page1),
            detail
        );
    }

    if let Some((fe_items, fe_rows)) = load_set_rows("fuzzy-exact") {
        let mut misses = Vec::new();
        for (it, r) in fe_items.iter().zip(&fe_rows) {
            let rank = r[0].parse::<i64>().unwrap_or(-1);
            let note = it.get(3).map(String::as_str).unwrap_or("");
            let cands = r.get(3).map(String::as_str).unwrap_or("");
            if note == "fuzzy_top1" && rank != 0 {
                misses.push(format!(
                    "{}→{} want #1 got r={} ({})",
                    it[1], it[2], rank, cands
                ));
            } else if note == "exact_top2" && !(0..2).contains(&rank) {
                misses.push(format!(
                    "{}→{} want top2 got r={} ({})",
                    it[1], it[2], rank, cands
                ));
            } else if matches!(note, "exact_top3" | "fuzzy_top3") && !(0..3).contains(&rank) {
                misses.push(format!(
                    "{}→{} want top3 got r={} ({})",
                    it[1], it[2], rank, cands
                ));
            }
        }
        let passed = misses.is_empty();
        ok &= passed;
        let detail = if !misses.is_empty() {
            misses[..misses.len().min(5)].join(", ")
        } else {
            format!(
                "top1={} top3={}",
                py_float(vf(&ours["fuzzy-exact"], "top1")),
                py_float(vf(&ours["fuzzy-exact"], "top3"))
            )
        };
        let _ = writeln!(
            out,
            "{} {}fuzzy-exact hybrid guard: {}",
            if passed { "PASS" } else { "FAIL" },
            prefix,
            detail
        );
    }

    for &(set_nm, floors) in ABSOLUTE_FLOORS {
        if set_nm == "exact-protect" || ours.get(set_nm).is_none() {
            continue;
        }
        let m = &ours[set_nm];
        let passed = floors.iter().all(|&(k, v)| vf(m, k) >= v);
        ok &= passed;
        let spec = floors
            .iter()
            .map(|&(k, v)| format!("{}>={}", k, py_float(v)))
            .collect::<Vec<_>>()
            .join(", ");
        let got = floors
            .iter()
            .map(|&(k, _)| format!("{}={}", k, py_float(vf(m, k))))
            .collect::<Vec<_>>()
            .join(" ");
        let _ = writeln!(
            out,
            "{} {}{} floor ({}): {}",
            if passed { "PASS" } else { "FAIL" },
            prefix,
            set_nm,
            spec,
            got
        );
    }

    if let Some(ul) = ours.get("user-learn") {
        let sm = &ul["session_metrics"];
        let recall_n = vi(sm, "recall_n");
        let recall_pre_non1_n = vi(sm, "recall_pre_non1_n");
        let recall_top1 = vf(sm, "recall_top1");
        let typo_learn_n = vi(sm, "typo_learn_n");
        let typo_learn_top1 = vf(sm, "typo_learn_top1");
        let typo_learn_top3 = vf(sm, "typo_learn_top3");
        let antipoison_clean = vf(sm, "antipoison_clean");
        let forget_clean = vf(sm, "forget_clean");
        // Never require pre-learning typo failures (`typo_learn_pre_non1_n`) so improving typo
        // correction never fails CI. Anti-poisoning and learned-phrase typo recovery are guarded
        // independently.
        let passed = recall_pre_non1_n >= 32.min(recall_n)
            && recall_top1 >= 90.0
            && antipoison_clean >= 95.0
            && forget_clean >= 95.0;
        ok &= passed;
        let _ = writeln!(
            out,
            "{} {}user-learn guard (non1={}/{}, recall>=90, antipoison>=95, forget>=95; typo_learn n={}): recall={} antipoison={} typo_learn={}/{} forget={}",
            if passed { "PASS" } else { "FAIL" },
            prefix,
            recall_pre_non1_n,
            recall_n,
            typo_learn_n,
            py_float(recall_top1),
            py_float(antipoison_clean),
            py_float(typo_learn_top1),
            py_float(typo_learn_top3),
            py_float(forget_clean)
        );
    }

    if let Some(mm) = ours
        .get("ctx-multiturn")
        .and_then(|x| x.get("multiturn_metrics"))
    {
        let sf = vi(mm, "setup_failures");
        let passed = sf == 0;
        ok &= passed;
        let _ = writeln!(
            out,
            "{} {}ctx-multiturn setup integrity (0 turn_commit failures): {}",
            if passed { "PASS" } else { "FAIL" },
            prefix,
            sf
        );
    }

    ok
}

pub fn bar(
    path: &Path,
    stack: Option<&str>,
    base_stack: Option<&str>,
    baseline_path: Option<&Path>,
) -> Result<(String, bool), String> {
    let mut summary = read_json(path)?;
    if let Some(bp) = baseline_path {
        if summary.get("ref").is_none() {
            let base_summary = read_json(bp)?;
            if let Some(obj) = summary.as_object_mut() {
                if let Some(v) = base_summary.get("core") {
                    obj.insert("ref".to_owned(), v.clone());
                } else if let Some(v) = base_summary.get("ref") {
                    obj.insert("ref".to_owned(), v.clone());
                }
            }
        }
    }
    let mut out = String::new();
    if let Some(st) = stack {
        let rf = base_stack.unwrap_or_else(|| {
            if st == "pinyin-core" && summary.get("core").is_some() {
                "core"
            } else {
                "ref"
            }
        });
        let ok = bar_one(path, &summary, st, rf, &format!("[{}] ", st), &mut out);
        return Ok((out, ok));
    }
    let mut ok = true;
    let mut ran = false;
    if summary.get("core").is_some() && summary.get("ref").is_some() {
        ran = true;
        ok &= bar_one(path, &summary, "core", "ref", "", &mut out);
    }
    if summary.get("pinyin-core").is_some() {
        let rf = if summary.get("core").is_some() {
            "core"
        } else {
            "ref"
        };
        if summary.get(rf).is_some() {
            ran = true;
            ok &= bar_one(
                path,
                &summary,
                "pinyin-core",
                rf,
                "[pinyin-core] ",
                &mut out,
            );
        }
    }
    if !ran {
        out.push_str("FAIL no comparable stacks in summary\n");
        return Ok((out, false));
    }
    Ok((out, ok))
}

pub fn profile(out_dir: &Path) -> Result<String, String> {
    let mut out = String::new();
    for &(stack, _) in STACKS {
        let prefix = format!("{}.", stack);
        let mut files = Vec::new();
        if let Ok(rd) = fs::read_dir(out_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                    if fname.starts_with(&prefix) && fname.ends_with(".tsv.prof") {
                        files.push(p);
                    }
                }
            }
        }
        files.sort();
        let mut head: Vec<String> = Vec::new();
        let mut rows: Vec<HashMap<String, f64>> = Vec::new();
        for f in files {
            let text = fs::read_to_string(&f).map_err(|e| e.to_string())?;
            let mut lines = text.lines();
            let Some(h) = lines.next() else {
                continue;
            };
            head = h.split('\t').map(ToOwned::to_owned).collect();
            for l in lines {
                let mut map = HashMap::new();
                for (k, v) in head.iter().zip(l.split('\t')) {
                    map.insert(k.clone(), v.parse::<f64>().unwrap_or(0.0));
                }
                rows.push(map);
            }
        }
        if rows.is_empty() || head.len() < 3 {
            continue;
        }
        let steps = &head[1..head.len() - 2];
        for r in &mut rows {
            let total: f64 = steps.iter().map(|s| r.get(s).copied().unwrap_or(0.0)).sum();
            r.insert("total".to_owned(), total);
        }
        rows.sort_by(|a, b| a["total"].total_cmp(&b["total"]));
        let slow_start = (rows.len() as f64 * 0.95) as usize;
        let slow = &rows[slow_start..];
        let _ = writeln!(out, "{}: {} keys, mean ms (slowest 5 %)", stack, rows.len());
        let mean_ms = |rs: &[HashMap<String, f64>], k: &str| {
            rs.iter().map(|r| r[k]).sum::<f64>() / rs.len() as f64 / 1000.0
        };
        for s in steps
            .iter()
            .map(String::as_str)
            .chain(std::iter::once("total"))
        {
            let _ = writeln!(
                out,
                "  {:14} {:6.2} ({:6.2})",
                s,
                mean_ms(&rows, s),
                mean_ms(slow, s)
            );
        }
        let mean_raw = |rs: &[HashMap<String, f64>], k: &str| {
            rs.iter().map(|r| r[k]).sum::<f64>() / rs.len() as f64
        };
        for s in ["decodes", "tokens"] {
            let _ = writeln!(
                out,
                "  {:14} {:6.1} ({:6.1})",
                s,
                mean_raw(&rows, s),
                mean_raw(slow, s)
            );
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sebtype-zh-score-{}-{}-{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn edit_distance_and_tightened_words_right() {
        let a: Vec<char> = "你好世界".chars().collect();
        let b: Vec<char> = "你好世界".chars().collect();
        assert_eq!(edit_distance(&a, &b), 0);
        let c: Vec<char> = "你好垃圾世界".chars().collect();
        assert_eq!(edit_distance(&a, &c), 2);

        assert_eq!(words_right("你好世界", &["你好", "世界"], "你好世界"), 2);
        // Extra garbage characters must be penalized strictly below 2.
        assert!(words_right("你好世界", &["你好", "世界"], "你好垃圾世界") < 2);
        assert_eq!(words_right("你好世界", &["你好", "世界"], "你垃好世界"), 1);
    }

    #[test]
    fn summarise_detects_page1_clutter_clone_clutter_wrong_len_hijack_and_deep_recall() {
        let d = tmp_dir("metrics");
        let sets_d = d.join("sets");
        let out_d = d.join("out");
        fs::create_dir_all(&sets_d).unwrap();
        fs::create_dir_all(&out_d).unwrap();

        // 1. Clean sent-chat:
        //    row 0: exact match + exact partial ("蒜香") + same-prefix near-clone ("蒜香排股" shares 蒜香排) + non-exact misread ("双向排骨")
        //    row 1: wrong-length top-1 hijack ("今天" for "今天天气") -> must count in hijack_rate & cer!
        //    row 2: target appears AFTER a same-prefix candidate -> target itself must be exempt from page1_clutter!
        fs::write(
            sets_d.join("sent-chat.tsv"),
            "\tsuanxiangpaigu\t蒜香排骨\t蒜香 排骨\n\tjintiantianqi\t今天天气\t今天 天气\n\tsuanxiangpaigu\t蒜香排骨\t蒜香 排骨\n",
        )
        .unwrap();
        fs::write(
            out_d.join("core.sent-chat.tsv"),
            "0\tsuanxiangpaigu\t蒜香排骨\t蒜香排骨|蒜香排股|双向排骨|蒜香\tW|W|W|P\n\
             -1\tjintiantianqi\t今天天气\t今天|今天天\tP|P\n\
             1\tsuanxiangpaigu\t蒜香排骨\t蒜香排股|蒜香排骨\tW|W\n",
        )
        .unwrap();
        fs::write(out_d.join("core.sent-chat.tsv.keys"), "100\nrss_kb 1024\n").unwrap();

        // 2. exact-protect: decoy in slot #5 (index 4, page 1!) must be caught as hijack!
        fs::write(
            sets_d.join("exact-protect.tsv"),
            "\tzishi\t姿势\tno_hijack=知识\n",
        )
        .unwrap();
        fs::write(
            out_d.join("core.exact-protect.tsv"),
            "0\tzishi\t姿势\t姿势|自恃|自噬|紫石|知识|字事\tW|W|W|W|W|W\n",
        )
        .unwrap();
        fs::write(
            out_d.join("core.exact-protect.tsv.keys"),
            "100\nrss_kb 1024\n",
        )
        .unwrap();

        // 3. rare-exact-recall: ranks 0, 25, 100, -1 -> top6=25%, top32=50%, top128=75%, miss_128=1
        fs::write(
            sets_d.join("rare-exact-recall.tsv"),
            "\tyazibibao\t睚眦必报\tslice=chengyu\n\
             \tpuyang\t濮阳\tslice=name_place\n\
             \tjiwuchuzu\t吉屋出租\tslice=compositional\n\
             \ttao\t饕\tslice=rare_char\n",
        )
        .unwrap();
        fs::write(
            out_d.join("core.rare-exact-recall.tsv"),
            "0\tyazibibao\t睚眦必报\t睚眦必报\tW\n\
             25\tpuyang\t濮阳\t普阳\tW\n\
             100\tjiwuchuzu\t吉屋出租\t机务处\tW\n\
             -1\ttao\t饕\t套\tW\n",
        )
        .unwrap();
        fs::write(
            out_d.join("core.rare-exact-recall.tsv.keys"),
            "100\nrss_kb 1024\n",
        )
        .unwrap();

        let json = summarise(&out_d, Some(&sets_d)).unwrap();
        let val: Value = serde_json::from_str(&json.to_python_json(false, false)).unwrap();

        let sc = &val["core"]["sent-chat"];
        // row 0 & row 2 have clone_clutter (2/3 = 66.7%)
        assert_eq!(vf(sc, "clone_clutter"), 66.7);
        // row 1 has wrong-length top-1 ("今天" len 2 vs "今天天气" len 4) -> hijack_rate = 33.3% (1/3)
        assert_eq!(vf(sc, "hijack_rate"), 33.3);
        // page1_clutter: row 0 has 2 clutter slots out of 4 ("蒜香排股", "双向排骨");
        // row 1 has 0 non-exact/clone slots out of 2 (both exact prefixes);
        // row 2 has 0 clutter slots out of 2 ("蒜香排股" is first exact candidate; "蒜香排骨" is target so exempt!).
        // Total: 2 / 8 = 25.0%.
        assert_eq!(vf(sc, "page1_clutter"), 25.0);
        // CER = 3 edits (0 + 2 + 1) / 12 total chars = 25.0%
        assert_eq!(vf(sc, "cer"), 25.0);

        let ep = &val["core"]["exact-protect"];
        // Slot #5 decoy "知识" must be caught on page 1 -> hijack_rate = 100.0
        assert_eq!(vf(ep, "hijack_rate"), 100.0);

        let rr = &val["core"]["rare-exact-recall"];
        assert_eq!(vf(rr, "top6"), 25.0);
        assert_eq!(vf(rr, "top32"), 50.0);
        assert_eq!(vf(rr, "top128"), 75.0);
        assert_eq!(vi(rr, "miss_128"), 1);

        let _ = fs::remove_dir_all(&d);
    }
}
