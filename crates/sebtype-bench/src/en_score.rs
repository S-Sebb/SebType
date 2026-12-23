//! English evaluation scorer.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::py_compat::{find_repo_root, fmt_commas, py_float, py_repr, py_round, JsonOut};

const I_FORMS: &[&str] = &["I", "I'm", "I'll", "I'd", "I've"];

// Exact bare forms from `android/test/english/make_sets.py`'s `HOMOGRAPHS`.
const HOMOGRAPH_BARE: &[&str] = &[
    "its", "were", "well", "hell", "shell", "shed", "wed", "ill", "id", "lets", "wont", "cant",
];

const QUALITY: &[&str] = &["changed", "fixed", "top1", "top3", "items"];

const STACKS: &[(&str, &str)] = &[
    ("today", "Today (2026-11-17, frozen): legacy keyboard"),
    ("sebtype", "SebType decoder + SebType's model"),
    (
        "core",
        "SebType: core/'s native English + rebuilt dictionary",
    ),
];

fn en_dir() -> PathBuf {
    find_repo_root().join("android/test/english")
}

fn pct(n: usize, d: usize) -> JsonOut {
    if d == 0 {
        JsonOut::Null
    } else {
        JsonOut::Float(py_round(100.0 * n as f64 / d as f64, 1))
    }
}

fn quantile(v: &[i64], q: f64) -> JsonOut {
    if v.is_empty() {
        return JsonOut::Null;
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    let idx = (s.len() - 1).min((q * s.len() as f64) as usize);
    JsonOut::Float(py_round(s[idx] as f64 / 1000.0, 2))
}

fn read_json(path: &Path) -> Result<Value, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {}", path.display(), e))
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

fn py_val_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".to_owned(),
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Bool(false)) => "False".to_owned(),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                py_float(f)
            } else {
                n.to_string()
            }
        }
        Some(Value::String(s)) => py_repr(s),
        Some(other) => other.to_string(),
    }
}

pub fn compare(s1: &Path, s2: &Path) -> Result<(String, bool), String> {
    let da = s1.parent().unwrap_or_else(|| Path::new("."));
    let db = s2.parent().unwrap_or_else(|| Path::new("."));
    let a = read_json(s1)?;
    let b = read_json(s2)?;

    let mut problems = Vec::new();
    let mut names_set = BTreeSet::new();
    for n in glob_any_stack_tsvs(da) {
        names_set.insert(n);
    }
    for n in glob_any_stack_tsvs(db) {
        names_set.insert(n);
    }
    let names: Vec<String> = names_set.into_iter().collect();

    for name in &names {
        let read_rows = |d: &Path| -> Vec<Vec<String>> {
            let p = d.join(name);
            if p.exists() {
                fs::read_to_string(&p)
                    .unwrap_or_default()
                    .lines()
                    .map(|r| r.split('\t').map(ToOwned::to_owned).collect())
                    .collect()
            } else {
                Vec::new()
            }
        };
        let ra = read_rows(da);
        let rb = read_rows(db);
        let set_name = name
            .split_once('.')
            .map(|(_, rest)| rest.strip_suffix(".tsv").unwrap_or(rest))
            .unwrap_or("");
        let ignore_shown_after = set_name == "ctx-multiturn";
        let mut first_diff: Option<(usize, &Vec<String>, &Vec<String>)> = None;
        let mut diff_count = 0usize;
        for (idx, (x, y)) in ra.iter().zip(&rb).enumerate() {
            let eq = if ignore_shown_after {
                x.get(..4.min(x.len())) == y.get(..4.min(y.len()))
                    && x.get(6.min(x.len())..) == y.get(6.min(y.len())..)
            } else {
                x.get(..4.min(x.len())) == y.get(..4.min(y.len()))
                    && x.get(5.min(x.len())..) == y.get(5.min(y.len())..)
            };
            if !eq {
                diff_count += 1;
                if first_diff.is_none() {
                    first_diff = Some((idx + 1, x, y));
                }
            }
        }
        if let Some((i, x, y)) = first_diff {
            fn g(v: &[String], k: usize) -> &str {
                v.get(k).map(String::as_str).unwrap_or("")
            }
            problems.push(format!(
                "{}: {} rows differ, first row {} (typed {}): committed, top 3, shown after {} | {} | {} vs {} | {} | {}",
                name,
                diff_count,
                i,
                py_repr(g(x, 0)),
                g(x, 2),
                g(x, 3),
                g(x, 5),
                g(y, 2),
                g(y, 3),
                g(y, 5)
            ));
        }
        if ra.len() != rb.len() {
            problems.push(format!("{}: {} vs {} rows", name, ra.len(), rb.len()));
        }
    }

    let mut all_stacks = BTreeSet::new();
    if let Some(o) = a.as_object() {
        all_stacks.extend(o.keys().cloned());
    }
    if let Some(o) = b.as_object() {
        all_stacks.extend(o.keys().cloned());
    }
    for stack in all_stacks {
        let mut all_sets = BTreeSet::new();
        if let Some(o) = a.get(&stack).and_then(Value::as_object) {
            all_sets.extend(o.keys().cloned());
        }
        if let Some(o) = b.get(&stack).and_then(Value::as_object) {
            all_sets.extend(o.keys().cloned());
        }
        for set_name in all_sets {
            let x = a.get(&stack).and_then(|s| s.get(&set_name));
            let y = b.get(&stack).and_then(|s| s.get(&set_name));
            for k in QUALITY.iter().copied().chain(std::iter::once("saved")) {
                let xv = x.and_then(|o| o.get(k));
                let yv = y.and_then(|o| o.get(k));
                if xv != yv {
                    problems.push(format!(
                        "{} {} {}: {} vs {}",
                        stack,
                        set_name,
                        k,
                        py_val_str(xv),
                        py_val_str(yv)
                    ));
                }
            }
        }
    }

    if names.is_empty() {
        problems.push("the runs have no results".to_owned());
    }
    if problems.is_empty() {
        Ok((
            "every row's results and every quality number equal\n".to_owned(),
            true,
        ))
    } else {
        Ok((format!("{}\n", problems.join("\n")), false))
    }
}

fn vf(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn vi(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn jnum(v: &Value, key: &str) -> String {
    match v.get(key) {
        None | Some(Value::Null) => "None".to_owned(),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                py_float(f)
            } else {
                n.to_string()
            }
        }
        Some(other) => other.to_string(),
    }
}

pub fn table(s1: &Path, s2: &Path, today: Option<&Path>) -> Result<String, String> {
    let mut a = read_json(s1)?;
    let mut b = read_json(s2)?;
    if let Some(tp) = today {
        let t = read_json(tp)?;
        if let Some(to) = t.as_object() {
            if let Some(ao) = a.as_object_mut() {
                for (k, v) in to {
                    ao.insert(k.clone(), v.clone());
                }
            }
            if let Some(bo) = b.as_object_mut() {
                for (k, v) in to {
                    bo.insert(k.clone(), v.clone());
                }
            }
        }
    }
    let stack_labels: HashMap<&str, &str> = STACKS.iter().copied().collect();
    let cols: Vec<&str> = STACKS
        .iter()
        .map(|&(k, _)| k)
        .filter(|&k| a.get(k).is_some())
        .collect();

    let mut out = String::new();
    let _ = writeln!(
        out,
        "| Measure (set, items) | {} |",
        cols.iter()
            .map(|k| stack_labels[k])
            .collect::<Vec<_>>()
            .join(" | ")
    );
    let _ = writeln!(out, "|---|{}", "---|".repeat(cols.len()));

    let mut row =
        |label: String, set_name: &str, fmt: &dyn Fn(&Value, Option<&Value>) -> String| {
            let mut cells = Vec::with_capacity(cols.len());
            for &k in &cols {
                let x = a[k].get(set_name);
                let y = b.get(k).and_then(|o| o.get(set_name));
                cells.push(match x {
                    Some(xv) => fmt(xv, y),
                    None => "–".to_owned(),
                });
            }
            let _ = writeln!(out, "| {} | {} |", label, cells.join(" | "));
        };

    let n_of = |s: &str| -> String {
        for &k in &cols {
            if let Some(m) = a[k].get(s) {
                return fmt_commas(vi(m, "items") as usize);
            }
        }
        "0".to_owned()
    };

    for (s, name) in [
        ("phone-typos", "phone typos"),
        ("text-typos", "phone typos in text messages"),
        ("misspellings", "Wikipedia misspellings"),
    ] {
        row(
            format!(
                "Typo fixed: a space commits the intended word ({}, {})",
                name,
                n_of(s)
            ),
            s,
            &|x, _| format!("{} %", jnum(x, "fixed")),
        );
        row(
            format!("Intended word first / in the top 3 ({})", name),
            s,
            &|x, _| format!("{} / {} %", jnum(x, "top1"), jnum(x, "top3")),
        );
    }

    for (s, name) in [
        ("contractions", "contractions typed without the apostrophe"),
        ("apostrophes", "contractions in sentences, typed without it"),
        (
            "homographs",
            "bare forms that are words too; kept / restored in brackets",
        ),
        ("capitals", "capitalised words"),
    ] {
        row(
            format!("Right word committed ({}, {})", name, n_of(s)),
            s,
            &|x, _| {
                let extra = if x.get("kept fixed").is_some() {
                    format!(
                        " ({} / {})",
                        jnum(x, "kept fixed"),
                        jnum(x, "restored fixed")
                    )
                } else {
                    String::new()
                };
                format!("{} %{}", jnum(x, "fixed"), extra)
            },
        );
    }

    row(
        format!(
            "Correct word wrongly changed (clean words, {})",
            n_of("clean")
        ),
        "clean",
        &|x, _| format!("{} %", jnum(x, "changed")),
    );

    for (s, name) in [
        ("next-chat", "chat sentences"),
        ("next-news", "news sentences"),
        ("next-texts", "text messages"),
    ] {
        row(
            format!(
                "Next word in the top 3, nothing typed ({}, {} words)",
                name,
                n_of(s)
            ),
            s,
            &|x, _| format!("{} %", jnum(x, "top3")),
        );
    }

    row(
        "Keystrokes saved by tapping the word once in the top 3 (clean words)".to_owned(),
        "clean",
        &|x, _| format!("{} %", jnum(x, "saved")),
    );

    if cols.iter().any(|&k| a[k].get("ctx-long").is_some()) {
        row(
            format!(
                "Long-context right word committed (`ctx-long`, {})",
                n_of("ctx-long")
            ),
            "ctx-long",
            &|x, _| {
                format!(
                    "{} % (top1 {} / top3 {} %)",
                    jnum(x, "fixed"),
                    jnum(x, "top1"),
                    jnum(x, "top3")
                )
            },
        );
        let ref_cl = cols.iter().find_map(|&k| a[k].get("ctx-long")).unwrap();
        if let Some(bins) = ref_cl.get("by_ctx_bin").and_then(Value::as_object) {
            for (bk, bv) in bins {
                let nb = vi(bv, "n");
                row(
                    format!("… `ctx-long` [{} BPE toks] committed ({})", bk, nb),
                    "ctx-long",
                    &|x, _| {
                        if let Some(bm) = x.get("by_ctx_bin").and_then(|o| o.get(bk)) {
                            format!("{} %", jnum(bm, "fixed"))
                        } else {
                            "–".to_owned()
                        }
                    },
                );
            }
        }
        if let Some(kinds) = ref_cl.get("by_kind").and_then(Value::as_object) {
            for (kk, kv) in kinds {
                let nk = vi(kv, "n");
                row(
                    format!("… `ctx-long` [{}] committed ({})", kk, nk),
                    "ctx-long",
                    &|x, _| {
                        if let Some(km) = x.get("by_kind").and_then(|o| o.get(kk)) {
                            format!("{} %", jnum(km, "fixed"))
                        } else {
                            "–".to_owned()
                        }
                    },
                );
            }
        }
    }

    if cols.iter().any(|&k| a[k].get("ctx-multiturn").is_some()) {
        let ref_mt = cols
            .iter()
            .find_map(|&k| a[k].get("ctx-multiturn"))
            .unwrap();
        let mm0 = ref_mt.get("multiturn_metrics");
        let tn = mm0.map(|x| vi(x, "turn_n")).unwrap_or(0);
        let en = mm0.map(|x| vi(x, "entity_n")).unwrap_or(0);
        let fn_ = mm0.map(|x| vi(x, "forget_n")).unwrap_or(0);
        row(
            format!(
                "Multi-turn sessions: turn fixed / entity shield (learned vs cold) / forget unshielded (`ctx-multiturn`, {}/{}/{})",
                tn, en, fn_
            ),
            "ctx-multiturn",
            &|x, _| {
                if let Some(mm) = x.get("multiturn_metrics") {
                    let sf = vi(mm, "setup_failures");
                    let suf = if sf != 0 {
                        format!(" [FAIL:{}]", sf)
                    } else {
                        String::new()
                    };
                    let learned = mm
                        .get("entity_learned_shield")
                        .map(|v| py_val_str(Some(v)))
                        .unwrap_or_else(|| "0.0".to_owned());
                    let cold = mm
                        .get("entity_cold_kept")
                        .map(|v| py_val_str(Some(v)))
                        .unwrap_or_else(|| "0.0".to_owned());
                    let fclean = mm
                        .get("forget_clean")
                        .map(|v| py_val_str(Some(v)))
                        .unwrap_or_else(|| "0.0".to_owned());
                    format!(
                        "{} / {} (+{} on hijacked vs cold {}) / {} % (clean {} %){}",
                        jnum(mm, "turn_fixed"),
                        jnum(mm, "entity_shield"),
                        learned,
                        cold,
                        jnum(mm, "forget_unshielded"),
                        fclean,
                        suf
                    )
                } else {
                    format!("{} %", jnum(x, "fixed"))
                }
            },
        );
    }

    if cols.iter().any(|&k| a[k].get("ctx-disambig").is_some()) {
        row(
            format!(
                "Context disambiguation right word committed (`ctx-disambig`, {})",
                n_of("ctx-disambig")
            ),
            "ctx-disambig",
            &|x, _| {
                format!(
                    "{} % (top1 {} / top3 {} %)",
                    jnum(x, "fixed"),
                    jnum(x, "top1"),
                    jnum(x, "top3")
                )
            },
        );
        let ref_cd = cols.iter().find_map(|&k| a[k].get("ctx-disambig")).unwrap();
        if let Some(kinds) = ref_cd.get("by_kind").and_then(Value::as_object) {
            for (kk, kv) in kinds {
                let nk = vi(kv, "n");
                row(
                    format!("… `ctx-disambig` [{}] committed ({})", kk, nk),
                    "ctx-disambig",
                    &|x, _| {
                        if let Some(km) = x.get("by_kind").and_then(|o| o.get(kk)) {
                            format!(
                                "{} % (top1 {} / top3 {} %)",
                                jnum(km, "fixed"),
                                jnum(km, "top1"),
                                jnum(km, "top3")
                            )
                        } else {
                            "–".to_owned()
                        }
                    },
                );
            }
        }
    }

    if cols
        .iter()
        .any(|&k| a[k].get("next-ctx-multiturn").is_some())
    {
        row(
            format!(
                "Multi-turn next word in top 3, nothing typed (`next-ctx-multiturn`, {})",
                n_of("next-ctx-multiturn")
            ),
            "next-ctx-multiturn",
            &|x, _| format!("{} %", jnum(x, "top3")),
        );
    }

    for (s, name) in [("clean", "clean words"), ("phone-typos", "phone typos")] {
        row(
            format!("Per key, ms p50 / p95 ({}; run 2 in brackets)", name),
            s,
            &|x, y| {
                let yv = y.unwrap_or(x);
                format!(
                    "{} / {} ({} / {})",
                    jnum(x, "key_ms_p50"),
                    jnum(x, "key_ms_p95"),
                    jnum(yv, "key_ms_p50"),
                    jnum(yv, "key_ms_p95")
                )
            },
        );
        row(
            format!("Per word, all its keys, ms p50 / p95 ({})", name),
            s,
            &|x, y| {
                let yv = y.unwrap_or(x);
                format!(
                    "{} / {} ({} / {})",
                    jnum(x, "word_ms_p50"),
                    jnum(x, "word_ms_p95"),
                    jnum(yv, "word_ms_p50"),
                    jnum(yv, "word_ms_p95")
                )
            },
        );
    }
    row(
        "Per next-word prediction, ms p50 / p95 (chat)".to_owned(),
        "next-chat",
        &|x, y| {
            let yv = y.unwrap_or(x);
            format!(
                "{} / {} ({} / {})",
                jnum(x, "ms_p50"),
                jnum(x, "ms_p95"),
                jnum(yv, "ms_p50"),
                jnum(yv, "ms_p95")
            )
        },
    );

    Ok(out)
}

#[derive(Clone, Copy)]
enum BarNum {
    Float(f64),
    Int(i64),
}

impl BarNum {
    fn as_f64(self) -> f64 {
        match self {
            BarNum::Float(f) => f,
            BarNum::Int(i) => i as f64,
        }
    }

    fn fmt_py(self) -> String {
        match self {
            BarNum::Float(f) => py_float(f),
            BarNum::Int(i) => i.to_string(),
        }
    }
}

pub fn bar(path: &Path, today_path: &Path) -> Result<(String, bool), String> {
    let ref_json = read_json(today_path)?;
    let today = &ref_json["today"];
    let floor = &ref_json["floor"];
    let ours = &read_json(path)?["core"];

    let mut checks: Vec<(String, BarNum, BarNum, f64)> = Vec::new();
    for set_name in ["phone-typos", "misspellings", "text-typos"] {
        for k in ["fixed", "top1", "top3"] {
            checks.push((
                format!("{} {} >= today - 2", set_name, k),
                BarNum::Float(vf(&ours[set_name], k)),
                BarNum::Float(vf(&today[set_name], k) - 2.0),
                1.0,
            ));
        }
    }
    checks.push((
        "clean changed <= today".to_owned(),
        BarNum::Float(vf(&ours["clean"], "changed")),
        BarNum::Float(vf(&today["clean"], "changed")),
        -1.0,
    ));
    for set_name in ["next-chat", "next-news", "next-texts"] {
        checks.push((
            format!("{} top3 >= 90 % of today", set_name),
            BarNum::Float(vf(&ours[set_name], "top3")),
            BarNum::Float(py_round(0.9 * vf(&today[set_name], "top3"), 1)),
            1.0,
        ));
    }
    for (set_name, k) in [
        ("contractions", "fixed"),
        ("apostrophes", "fixed"),
        ("homographs", "kept fixed"),
        ("homographs", "restored fixed"),
        ("capitals", "fixed"),
    ] {
        checks.push((
            format!("{} {} >= floor", set_name, k),
            BarNum::Float(vf(&ours[set_name], k)),
            BarNum::Float(vf(&floor[set_name], k)),
            1.0,
        ));
    }
    let cap_sum = |s: &Value| -> i64 {
        ["contractions", "apostrophes", "homographs"]
            .iter()
            .map(|&n| vi(&s[n], "capitalised"))
            .sum()
    };
    checks.push((
        "contractions, apostrophes, homographs capitalised wrongly <= floor".to_owned(),
        BarNum::Int(cap_sum(ours)),
        BarNum::Int(cap_sum(floor)),
        -1.0,
    ));
    let low_sum: i64 = ["contractions", "apostrophes", "homographs"]
        .iter()
        .map(|&n| vi(&ours[n], "lowercased"))
        .sum();
    checks.push((
        "contractions, apostrophes, homographs lowercased wrongly".to_owned(),
        BarNum::Int(low_sum),
        BarNum::Int(0),
        -1.0,
    ));
    checks.push((
        "capitals lowercased wrongly, I's forms aside".to_owned(),
        BarNum::Int(vi(&ours["capitals"], "lowercased") - vi(&ours["capitals"], "lowercased I")),
        BarNum::Int(5),
        -1.0,
    ));
    let gained_sum: i64 = ours
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(n, v)| {
                    !matches!(n.as_str(), "homographs" | "ctx-long" | "ctx-multiturn")
                        && v.get("gained apostrophes").is_some()
                })
                .map(|(_, v)| vi(v, "gained apostrophes"))
                .sum()
        })
        .unwrap_or(0);
    checks.push((
        "gained apostrophes, homographs aside".to_owned(),
        BarNum::Int(gained_sum),
        BarNum::Int(2),
        -1.0,
    ));
    for set_name in ["clean", "phone-typos"] {
        checks.push((
            format!("{} per-key p95 <= today", set_name),
            BarNum::Float(vf(&ours[set_name], "key_ms_p95")),
            BarNum::Float(vf(&today[set_name], "key_ms_p95")),
            -1.0,
        ));
    }
    if let Some(mm) = ours
        .get("ctx-multiturn")
        .and_then(|x| x.get("multiturn_metrics"))
    {
        checks.push((
            "ctx-multiturn setup integrity (0 turn_commit failures)".to_owned(),
            BarNum::Int(vi(mm, "setup_failures")),
            BarNum::Int(0),
            -1.0,
        ));
    }

    let mut out = String::new();
    let mut ok = true;
    for (name, value, limit, sign) in checks {
        let passed = (value.as_f64() - limit.as_f64()) * sign >= 0.0;
        ok &= passed;
        let _ = writeln!(
            out,
            "{} {}: {} (bar {})",
            if passed { "PASS" } else { "FAIL" },
            name,
            value.fmt_py(),
            limit.fmt_py()
        );
    }
    Ok((out, ok))
}

fn wrong_case(row: &[String], wrong: fn(char, char) -> bool) -> bool {
    let committed = &row[2];
    let target = &row[1];
    committed != target
        && committed.to_lowercase() == target.to_lowercase()
        && committed
            .chars()
            .zip(target.chars())
            .any(|(c, t)| wrong(c, t))
}

fn load_notes(set_name: &str) -> Vec<String> {
    let p = en_dir().join("sets").join(format!("{}.tsv", set_name));
    let Ok(text) = fs::read_to_string(&p) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.is_empty())
        .map(|l| l.split('\t').nth(5).unwrap_or("").to_owned())
        .collect()
}

fn parse_note(note: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for tok in note.split(';') {
        if let Some((k, v)) = tok.split_once('=') {
            out.insert(k.to_owned(), v.to_owned());
        }
    }
    out
}

pub fn summarise(run_dir: &Path) -> Result<JsonOut, String> {
    let mut files = Vec::new();
    if let Ok(rd) = fs::read_dir(run_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                if fname.ends_with(".tsv") {
                    files.push(p);
                }
            }
        }
    }
    files.sort();

    let mut summary: BTreeMap<String, BTreeMap<String, JsonOut>> = BTreeMap::new();

    for f in files {
        let fname = f.file_name().and_then(|s| s.to_str()).unwrap();
        let mut split = fname.split('.');
        let stack = split.next().unwrap_or("").to_owned();
        let set_name = split.next().unwrap_or("").to_owned();

        let text = fs::read_to_string(&f).map_err(|e| format!("{}: {}", f.display(), e))?;
        let rows: Vec<Vec<String>> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| l.split('\t').map(ToOwned::to_owned).collect())
            .collect();

        let mut keys: Vec<i64> = Vec::new();
        let mut words: Vec<i64> = Vec::new();
        let mut top3: Vec<Vec<String>> = Vec::with_capacity(rows.len());

        for r in &rows {
            let mut wsum = 0i64;
            for t in r[4].split(',').filter(|t| !t.is_empty()) {
                let v = t.parse::<i64>().unwrap_or(0);
                keys.push(v);
                wsum += v;
            }
            words.push(wsum);
            top3.push(if r[3].is_empty() {
                Vec::new()
            } else {
                r[3].split(',').map(ToOwned::to_owned).collect()
            });
        }

        let mut s = JsonOut::obj();
        s.push(("items".to_owned(), JsonOut::Int(rows.len() as i64)));

        if set_name.starts_with("next-") {
            let hits = rows
                .iter()
                .zip(&top3)
                .filter(|(r, t)| {
                    let tl = r[1].to_lowercase();
                    t.iter().any(|w| w.to_lowercase() == tl)
                })
                .count();
            s.push(("top3".to_owned(), pct(hits, rows.len())));
            s.push(("ms_p50".to_owned(), quantile(&keys, 0.5)));
            s.push(("ms_p95".to_owned(), quantile(&keys, 0.95)));
        } else if set_name == "ctx-multiturn" {
            let notes = load_notes(&set_name);
            let mut turn_rows: Vec<(String, usize)> = Vec::new();
            let mut ent_rows: Vec<(String, usize)> = Vec::new();
            let mut fg_rows: Vec<(String, usize)> = Vec::new();
            let mut cold_committed: HashMap<String, String> = HashMap::new();
            let mut ent_committed: HashMap<String, String> = HashMap::new();
            let mut setup_fail_sessions: HashSet<String> = HashSet::new();
            let mut verify_keys: Vec<i64> = Vec::new();
            let mut verify_words: Vec<i64> = Vec::new();

            for (idx, r) in rows.iter().enumerate() {
                let nd = parse_note(notes.get(idx).map(String::as_str).unwrap_or(""));
                let act = nd.get("action").map(String::as_str).unwrap_or("");
                let sid = nd.get("s").cloned().unwrap_or_default();
                if act == "turn_commit" {
                    let expected = if !r[1].is_empty() { &r[1] } else { &r[0] };
                    if &r[2] != expected {
                        setup_fail_sessions.insert(if sid.is_empty() {
                            format!("row_{}", idx)
                        } else {
                            sid
                        });
                    }
                    continue;
                }
                if r[2] == "__SETUP_FAIL__" {
                    setup_fail_sessions.insert(if sid.is_empty() {
                        format!("row_{}", idx)
                    } else {
                        sid
                    });
                    continue;
                }
                let mut wsum = 0i64;
                for x in r[4].split(',').filter(|x| !x.is_empty()) {
                    let v = x.parse::<i64>().unwrap_or(0);
                    verify_keys.push(v);
                    wsum += v;
                }
                verify_words.push(wsum);
                match act {
                    "probe_cold" => {
                        cold_committed.insert(sid, r[2].clone());
                    }
                    "verify_turn" => {
                        turn_rows.push((sid, idx));
                    }
                    "verify_entity" => {
                        ent_committed.insert(sid.clone(), r[2].clone());
                        ent_rows.push((sid, idx));
                    }
                    "forget" => {
                        fg_rows.push((sid, idx));
                    }
                    _ => {}
                }
            }

            let mut vrows = Vec::with_capacity(turn_rows.len() + ent_rows.len());
            vrows.extend(turn_rows.iter().cloned());
            vrows.extend(ent_rows.iter().cloned());
            let vn = vrows.len();

            let mut ent_cold_kept = 0usize;
            let mut ent_cold_n = 0usize;
            let mut ent_hijacked_n = 0usize;
            let mut ent_learned_ok = 0usize;
            for (sid, idx) in &ent_rows {
                let r = &rows[*idx];
                if let Some(cold) = cold_committed.get(sid) {
                    ent_cold_n += 1;
                    if cold == &r[1] {
                        ent_cold_kept += 1;
                    } else {
                        ent_hijacked_n += 1;
                        if r[2] == r[1] {
                            ent_learned_ok += 1;
                        }
                    }
                }
            }

            let mut fg_clean = 0usize;
            let mut fg_changed_n = 0usize;
            let mut fg_reverted_ok = 0usize;
            for (sid, idx) in &fg_rows {
                let r = &rows[*idx];
                if let Some(cold) = cold_committed.get(sid) {
                    let reverted = &r[2] == cold;
                    if reverted {
                        fg_clean += 1;
                    }
                    if cold != &r[1] && ent_committed.get(sid) == Some(&r[1]) {
                        fg_changed_n += 1;
                        if reverted {
                            fg_reverted_ok += 1;
                        }
                    }
                } else if r[2] != r[1] {
                    fg_clean += 1;
                }
            }

            let count_fixed = |list: &[(String, usize)]| {
                list.iter()
                    .filter(|(_, i)| rows[*i][2] == rows[*i][1])
                    .count()
            };
            let count_top1 = |list: &[(String, usize)]| {
                list.iter()
                    .filter(|(_, i)| top3[*i].first() == Some(&rows[*i][1]))
                    .count()
            };
            let count_top3 = |list: &[(String, usize)]| {
                list.iter()
                    .filter(|(_, i)| top3[*i].contains(&rows[*i][1]))
                    .count()
            };

            s.push(("verify_items".to_owned(), JsonOut::Int(vn as i64)));
            s.push(("fixed".to_owned(), pct(count_fixed(&vrows), vn)));
            s.push(("top1".to_owned(), pct(count_top1(&vrows), vn)));
            s.push(("top3".to_owned(), pct(count_top3(&vrows), vn)));
            s.push((
                "multiturn_metrics".to_owned(),
                JsonOut::Obj(vec![
                    (
                        "setup_failures".to_owned(),
                        JsonOut::Int(setup_fail_sessions.len() as i64),
                    ),
                    ("turn_n".to_owned(), JsonOut::Int(turn_rows.len() as i64)),
                    (
                        "turn_fixed".to_owned(),
                        pct(count_fixed(&turn_rows), turn_rows.len()),
                    ),
                    (
                        "turn_top1".to_owned(),
                        pct(count_top1(&turn_rows), turn_rows.len()),
                    ),
                    (
                        "turn_top3".to_owned(),
                        pct(count_top3(&turn_rows), turn_rows.len()),
                    ),
                    ("entity_n".to_owned(), JsonOut::Int(ent_rows.len() as i64)),
                    (
                        "entity_shield".to_owned(),
                        pct(count_fixed(&ent_rows), ent_rows.len()),
                    ),
                    (
                        "entity_cold_kept".to_owned(),
                        pct(ent_cold_kept, ent_cold_n),
                    ),
                    (
                        "entity_cold_hijacked_n".to_owned(),
                        JsonOut::Int(ent_hijacked_n as i64),
                    ),
                    (
                        "entity_learned_shield".to_owned(),
                        pct(ent_learned_ok, ent_hijacked_n),
                    ),
                    ("forget_n".to_owned(), JsonOut::Int(fg_rows.len() as i64)),
                    (
                        "forget_unshielded".to_owned(),
                        pct(
                            fg_rows
                                .iter()
                                .filter(|(_, i)| rows[*i][2] != rows[*i][1])
                                .count(),
                            fg_rows.len(),
                        ),
                    ),
                    ("forget_clean".to_owned(), pct(fg_clean, fg_rows.len())),
                    (
                        "forget_changed_on_learn_n".to_owned(),
                        JsonOut::Int(fg_changed_n as i64),
                    ),
                    (
                        "forget_reverted_pct".to_owned(),
                        pct(fg_reverted_ok, fg_changed_n),
                    ),
                ]),
            ));
            s.push(("key_ms_p50".to_owned(), quantile(&verify_keys, 0.5)));
            s.push(("key_ms_p95".to_owned(), quantile(&verify_keys, 0.95)));
            s.push(("word_ms_p50".to_owned(), quantile(&verify_words, 0.5)));
            s.push(("word_ms_p95".to_owned(), quantile(&verify_words, 0.95)));
        } else {
            let bare_ok: HashSet<&str> = if set_name == "text-typos" {
                HOMOGRAPH_BARE.iter().copied().collect()
            } else {
                HashSet::new()
            };
            let gained = rows
                .iter()
                .filter(|r| {
                    r[2].contains('\'')
                        && !r[1].contains('\'')
                        && r[2].replace('\'', "").to_lowercase() == r[1].to_lowercase()
                        && !bare_ok.contains(r[1].to_lowercase().as_str())
                })
                .count();
            s.push(("gained apostrophes".to_owned(), JsonOut::Int(gained as i64)));

            if set_name == "clean" {
                s.push((
                    "changed".to_owned(),
                    pct(rows.iter().filter(|r| r[2] != r[1]).count(), rows.len()),
                ));
                let full: usize = rows.iter().map(|r| r[1].chars().count() + 1).sum();
                let spent: usize = rows
                    .iter()
                    .map(|r| {
                        let shown = r[5].parse::<usize>().unwrap_or(0);
                        if shown != 0 {
                            shown + 1
                        } else {
                            r[1].chars().count() + 1
                        }
                    })
                    .sum();
                s.push(("saved".to_owned(), pct(full - spent, full)));
            } else {
                s.push((
                    "fixed".to_owned(),
                    pct(rows.iter().filter(|r| r[2] == r[1]).count(), rows.len()),
                ));
                let cap_cnt = rows
                    .iter()
                    .filter(|r| wrong_case(r, |c, t| c.is_uppercase() && t.is_lowercase()))
                    .count();
                let low_cnt = rows
                    .iter()
                    .filter(|r| wrong_case(r, |c, t| c.is_lowercase() && t.is_uppercase()))
                    .count();
                let low_i_cnt = rows
                    .iter()
                    .filter(|r| {
                        I_FORMS.contains(&r[1].as_str())
                            && wrong_case(r, |c, t| c.is_lowercase() && t.is_uppercase())
                    })
                    .count();
                s.push(("capitalised".to_owned(), JsonOut::Int(cap_cnt as i64)));
                s.push(("lowercased".to_owned(), JsonOut::Int(low_cnt as i64)));
                s.push(("lowercased I".to_owned(), JsonOut::Int(low_i_cnt as i64)));

                if set_name == "homographs" {
                    for (k, same) in [("kept", true), ("restored", false)] {
                        let part: Vec<&Vec<String>> =
                            rows.iter().filter(|r| (r[0] == r[1]) == same).collect();
                        let fixed = part.iter().filter(|r| r[2] == r[1]).count();
                        s.push((format!("{} fixed", k), pct(fixed, part.len())));
                    }
                }
                s.push((
                    "top1".to_owned(),
                    pct(
                        rows.iter()
                            .zip(&top3)
                            .filter(|(r, t)| t.first() == Some(&r[1]))
                            .count(),
                        rows.len(),
                    ),
                ));
                s.push((
                    "top3".to_owned(),
                    pct(
                        rows.iter()
                            .zip(&top3)
                            .filter(|(r, t)| t.contains(&r[1]))
                            .count(),
                        rows.len(),
                    ),
                ));

                if set_name == "ctx-long" || set_name == "ctx-disambig" {
                    let notes = load_notes(&set_name);
                    let mut bins: BTreeMap<String, Vec<usize>> = BTreeMap::new();
                    let mut kinds: BTreeMap<String, Vec<usize>> = BTreeMap::new();
                    for idx in 0..rows.len() {
                        let nd = parse_note(notes.get(idx).map(String::as_str).unwrap_or(""));
                        if let Some(b) = nd.get("bin") {
                            bins.entry(b.clone()).or_default().push(idx);
                        } else if set_name == "ctx-long" {
                            bins.entry("other".to_owned()).or_default().push(idx);
                        }
                        let kind = nd
                            .get("kind")
                            .cloned()
                            .unwrap_or_else(|| "other".to_owned());
                        kinds.entry(kind).or_default().push(idx);
                    }
                    let build_group = |g: BTreeMap<String, Vec<usize>>| {
                        JsonOut::Obj(
                            g.into_iter()
                                .map(|(gk, v)| {
                                    let n = v.len();
                                    let fx =
                                        v.iter().filter(|&&i| rows[i][2] == rows[i][1]).count();
                                    let t1 = v
                                        .iter()
                                        .filter(|&&i| top3[i].first() == Some(&rows[i][1]))
                                        .count();
                                    let t3 = v
                                        .iter()
                                        .filter(|&&i| top3[i].contains(&rows[i][1]))
                                        .count();
                                    (
                                        gk,
                                        JsonOut::Obj(vec![
                                            ("n".to_owned(), JsonOut::Int(n as i64)),
                                            ("fixed".to_owned(), pct(fx, n)),
                                            ("top1".to_owned(), pct(t1, n)),
                                            ("top3".to_owned(), pct(t3, n)),
                                        ]),
                                    )
                                })
                                .collect(),
                        )
                    };
                    if !bins.is_empty() {
                        s.push(("by_ctx_bin".to_owned(), build_group(bins)));
                    }
                    if !kinds.is_empty() {
                        s.push(("by_kind".to_owned(), build_group(kinds)));
                    }
                }
            }
            s.push(("key_ms_p50".to_owned(), quantile(&keys, 0.5)));
            s.push(("key_ms_p95".to_owned(), quantile(&keys, 0.95)));
            s.push(("word_ms_p50".to_owned(), quantile(&words, 0.5)));
            s.push(("word_ms_p95".to_owned(), quantile(&words, 0.95)));
        }

        summary
            .entry(stack)
            .or_default()
            .insert(set_name, JsonOut::Obj(s));
    }

    Ok(JsonOut::Obj(
        summary
            .into_iter()
            .map(|(st, sets)| (st, JsonOut::Obj(sets.into_iter().collect())))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sebtype-en-score-{}-{}-{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn summarise_and_compare_english_runs() {
        let root = temp_dir("en-basic");
        let r1 = root.join("r1");
        let r2 = root.join("r2");
        fs::create_dir_all(&r1).unwrap();
        fs::create_dir_all(&r2).unwrap();
        for (dir, lat) in [(&r1, "1000,1100"), (&r2, "1200,1300")] {
            fs::write(
                dir.join("core.clean.tsv"),
                format!("hello\thello\thello\thello,world,hi\t{lat}\t2\nworld\tworld\tworls\tworls,world,word\t{lat}\t0\n"),
            )
            .unwrap();
            fs::write(
                dir.join("core.homographs.tsv"),
                format!("its\tits\tits\tits,it's,is\t{lat}\t0\nits\tit's\tit's\tit's,its,is\t{lat}\t0\n"),
            )
            .unwrap();
            fs::write(
                dir.join("core.next-chat.tsv"),
                "\thello\t\thello,world,hi\t1500\t0\n\tmissing\t\ta,b,c\t2000\t0\n",
            )
            .unwrap();
            let s = summarise(dir).unwrap().to_python_json(true, true);
            fs::write(dir.join("summary.json"), s).unwrap();
        }
        let s1 = r1.join("summary.json");
        let s2 = r2.join("summary.json");
        let v1 = read_json(&s1).unwrap();
        assert_eq!(v1["core"]["clean"]["changed"], 50.0);
        assert_eq!(v1["core"]["homographs"]["kept fixed"], 100.0);
        assert_eq!(v1["core"]["homographs"]["restored fixed"], 100.0);
        assert_eq!(v1["core"]["next-chat"]["top3"], 50.0);
        let (msg, ok) = compare(&s1, &s2).unwrap();
        assert!(ok, "unexpected compare fail: {}", msg);
        let _ = fs::remove_dir_all(&root);
    }
}
