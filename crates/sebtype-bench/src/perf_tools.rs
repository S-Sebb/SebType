//! Android Perfetto / performance summary & reference CLI tools:
//! ports of `android/perf/{opens,textdiff,reference,table}.py`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::difflib::{OpcodeTag, SequenceMatcher};
use crate::perf_reference::{self, RefRow};
use crate::py_compat::{median, parse_csv_dicts, py_repr, py_round_i64};

// ---------------------------------------------------------------------------
// opens (android/perf/opens.py)
// ---------------------------------------------------------------------------

pub fn run_opens(kind: &str, path: &Path) -> Result<String, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let rows = parse_csv_dicts(&text);
    let mut ms: Vec<f64> = Vec::new();
    for r in rows {
        if r.get("kind").map(String::as_str) == Some(kind) {
            if let Some(raw) = r.get("ms") {
                if !raw.is_empty() && raw != "[NULL]" {
                    let v = raw
                        .parse::<f64>()
                        .map_err(|e| format!("invalid ms {raw:?}: {e}"))?;
                    ms.push(v);
                }
            }
        }
    }
    if ms.is_empty() {
        return Err(format!(
            "no {} keyboard open (request → keyboard frame) in the trace",
            kind
        ));
    }
    if kind == "first" {
        Ok(format!("open_ms={:.0}\n", ms[0]))
    } else {
        ms.sort_by(|a, b| a.total_cmp(b));
        let med = median(&ms);
        let p95_idx = (ms.len() - 1).min(py_round_i64(0.95 * (ms.len() - 1) as f64) as usize);
        let p95 = ms[p95_idx];
        let max_v = *ms.last().unwrap();
        Ok(format!(
            "n={}\np50_ms={:.0}\np95_ms={:.0}\nmax_ms={:.0}\n",
            ms.len(),
            med,
            p95,
            max_v
        ))
    }
}

// ---------------------------------------------------------------------------
// textdiff (android/perf/textdiff.py)
// ---------------------------------------------------------------------------

pub fn run_textdiff(
    tapped: &str,
    field_path: &Path,
    filler_chars: usize,
) -> Result<(String, i32), String> {
    let field_raw =
        fs::read_to_string(field_path).map_err(|e| format!("{}: {}", field_path.display(), e))?;
    let field_norm = field_raw.replace("\r\n", "\n");
    let field = field_norm.trim_end_matches('\n');
    let mut filler = String::new();
    while filler.len() < filler_chars {
        filler.push_str("The quick brown fox jumps over the lazy dog. ");
    }
    let filler_len = filler.chars().count();
    let want_str = format!("{}{}", filler, tapped).to_lowercase();
    let got_str = field.to_lowercase();
    let want: Vec<char> = want_str.chars().collect();
    let got: Vec<char> = got_str.chars().collect();

    let matcher = SequenceMatcher::new(&want, &got);
    let mut ops: std::collections::VecDeque<_> = matcher
        .get_opcodes()
        .into_iter()
        .filter(|o| o.tag != OpcodeTag::Equal)
        .collect();

    let slice_str = |v: &[char], a: usize, b: usize| -> String { v[a..b].iter().collect() };

    let mut diffs = Vec::new();
    while let Some(op) = ops.pop_front() {
        let start_ctx = filler_len.max(op.i1.saturating_sub(12)).min(op.i1);
        let pos = op.i1 as isize - filler_len as isize + 1;
        let at = format!(
            "at {} after {}",
            pos,
            py_repr(&slice_str(&want, start_ctx, op.i1))
        );

        let is_swap = if let Some(nxt) = ops.front() {
            let pair_ok = (op.tag == OpcodeTag::Insert && nxt.tag == OpcodeTag::Delete)
                || (op.tag == OpcodeTag::Delete && nxt.tag == OpcodeTag::Insert);
            let close = nxt.i1 <= op.i2 + 1;
            let text1 = if op.i1 < op.i2 {
                slice_str(&want, op.i1, op.i2)
            } else {
                slice_str(&got, op.j1, op.j2)
            };
            let text2 = if nxt.i1 < nxt.i2 {
                slice_str(&want, nxt.i1, nxt.i2)
            } else {
                slice_str(&got, nxt.j1, nxt.j2)
            };
            pair_ok && close && text1 == text2
        } else {
            false
        };

        if is_swap {
            let nxt = ops.pop_front().unwrap();
            diffs.push(format!(
                "out of order: {} became {} {}",
                py_repr(&slice_str(&want, op.i1, nxt.i2)),
                py_repr(&slice_str(&got, op.j1, nxt.j2)),
                at
            ));
        } else {
            match op.tag {
                OpcodeTag::Delete => {
                    diffs.push(format!(
                        "missing {} {}",
                        py_repr(&slice_str(&want, op.i1, op.i2)),
                        at
                    ));
                }
                OpcodeTag::Insert => {
                    diffs.push(format!(
                        "extra {} {}",
                        py_repr(&slice_str(&got, op.j1, op.j2)),
                        at
                    ));
                }
                OpcodeTag::Replace => {
                    diffs.push(format!(
                        "{} became {} {}",
                        py_repr(&slice_str(&want, op.i1, op.i2)),
                        py_repr(&slice_str(&got, op.j1, op.j2)),
                        at
                    ));
                }
                OpcodeTag::Equal => {}
            }
        }
    }

    if diffs.is_empty() {
        Ok(("ok\n".to_owned(), 0))
    } else {
        Ok((format!("{}\n", diffs.join("\n")), 1))
    }
}

// ---------------------------------------------------------------------------
// reference (android/perf/reference.py)
// ---------------------------------------------------------------------------

const REF_COMMENT: &[&str] = &[
    "The reference keyboard's numbers on this phone, which android/perf/perf.sh --compare compares SebType with (#684).",
    "perf.sh measures it again (and rewrites this file, to be committed) when a depends line or a row's version no",
    "longer matches, or with PERF_REFERENCE=1. Its setting lines say how: they are kept, and a new phone's file starts",
    "with them alone. Typing rows hold one value per test field, the rest one per run (android/perf/reference.py).",
];

const REF_SETS: &[(&str, &str)] = &[
    ("zh", "中 (700 ms a key)"),
    ("ja", "日 (700 ms a key)"),
    ("ja-fast", "日 fast (100 ms a key)"),
    ("en", "EN (700 ms a key)"),
    ("fast", "Fast typing (100 ms a key)"),
    ("long", "Long field (20,000 characters, 100 ms a key)"),
];

enum RowSource {
    FieldPct {
        phase: &'static str,
        p: usize,
        col: &'static str,
    },
    FieldLate {
        phase: &'static str,
    },
    Run {
        phase: &'static str,
        key: &'static str,
        scale: f64,
    },
}

struct RowSpec {
    name: String,
    version: &'static str,
    unit: &'static str,
    label: String,
    source: RowSource,
}

fn ref_rows() -> Vec<RowSpec> {
    let mut rows = Vec::new();
    for &(phase, label) in REF_SETS {
        for &(what, column, text) in &[
            ("handle", "handle_ms", "key handling (main thread)"),
            ("text", "text_ms", "key → text on screen"),
            ("idle", "settle_ms", "key → keyboard idle"),
        ] {
            if phase == "zh" && what == "text" {
                continue;
            }
            for p in [50usize, 95] {
                rows.push(RowSpec {
                    name: format!("{}-{}-p{}", phase, what, p),
                    version: "1",
                    unit: "ms",
                    label: format!("{}: {}, p{}", label, text, p),
                    source: RowSource::FieldPct {
                        phase,
                        p,
                        col: column,
                    },
                });
            }
        }
        rows.push(RowSpec {
            name: format!("{}-late", phase),
            version: "1",
            unit: "%",
            label: format!("{}: frames late because of the app", label),
            source: RowSource::FieldLate { phase },
        });
    }
    for &(phase, label) in &[
        ("warm-open", "Keyboard open, warm"),
        ("cold-open", "Keyboard open, cold"),
    ] {
        for (p, key) in [(50, "p50_ms"), (95, "p95_ms")] {
            rows.push(RowSpec {
                name: format!("{}-p{}", phase, p),
                version: "1",
                unit: "ms",
                label: format!("{}, p{}", label, p),
                source: RowSource::Run {
                    phase,
                    key,
                    scale: 1.0,
                },
            });
        }
    }
    for &(phase, key, label) in &[
        ("idle", "pss_idle_kb", "idle, fresh process"),
        ("zh", "pss_kb", "after 中"),
        ("ja", "pss_kb", "after 中 and then 日"),
        ("en", "pss_kb", "after EN, all three used"),
        ("fast", "pss_kb", "after fast EN, all three used"),
        (
            "cold-open",
            "pss_idle_kb",
            "idle, fresh process after the cold opens",
        ),
    ] {
        rows.push(RowSpec {
            name: format!("pss-{}", phase),
            version: "1",
            unit: "MB",
            label: format!("Memory (PSS) {}", label),
            source: RowSource::Run {
                phase,
                key,
                scale: 1024.0,
            },
        });
    }
    rows.push(RowSpec {
        name: "apk".to_owned(),
        version: "1",
        unit: "MB",
        label: "APK size".to_owned(),
        source: RowSource::Run {
            phase: "compare-setup",
            key: "apk_mb",
            scale: 1.0,
        },
    });
    rows
}

fn read_out_map(work: &Path, phase: &str) -> HashMap<String, String> {
    let Ok(text) = fs::read_to_string(work.join(format!("{}.out", phase))) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.to_owned(), v.to_owned());
        }
    }
    map
}

fn read_fields(work: &Path, phase: &str) -> Result<Vec<Vec<BTreeMap<String, String>>>, String> {
    let csv_path = work.join(format!("{}.csv", phase));
    let text = fs::read_to_string(&csv_path).map_err(|e| e.to_string())?;
    let rows = parse_csv_dicts(&text);
    let out = read_out_map(work, phase);
    let typed = out
        .get("typed")
        .ok_or_else(|| format!("missing typed in {}.out", phase))?;
    let n = typed.split(',').count();
    if n == 0 {
        return Err("zero fields".to_owned());
    }
    let size = rows.len() / n;
    let mut res = Vec::with_capacity(n);
    for i in 0..n {
        res.push(rows[i * size..(i + 1) * size].to_vec());
    }
    Ok(res)
}

fn eval_row(work: &Path, src: &RowSource) -> Result<Vec<f64>, String> {
    match *src {
        RowSource::FieldPct { phase, p, col } => {
            let fields = read_fields(work, phase)?;
            let mut out = Vec::with_capacity(fields.len());
            for rows in fields {
                let mut v: Vec<f64> = Vec::new();
                for r in &rows {
                    let raw = r
                        .get(col)
                        .ok_or_else(|| format!("missing column {}", col))?;
                    if !raw.is_empty() && raw != "[NULL]" {
                        v.push(raw.parse::<f64>().map_err(|e| e.to_string())?);
                    }
                }
                if v.is_empty() {
                    return Err(format!("no {} in a test field", col));
                }
                v.sort_by(|a, b| a.total_cmp(b));
                let val = if p == 50 {
                    median(&v)
                } else {
                    let idx = (v.len() - 1)
                        .min(py_round_i64(p as f64 / 100.0 * (v.len() - 1) as f64) as usize);
                    v[idx]
                };
                out.push(val);
            }
            Ok(out)
        }
        RowSource::FieldLate { phase } => {
            let fields = read_fields(work, phase)?;
            let mut out = Vec::with_capacity(fields.len());
            for rows in fields {
                let mut jank: i64 = 0;
                let mut frames: i64 = 0;
                for r in &rows {
                    let aj = r
                        .get("app_jank")
                        .ok_or_else(|| "missing app_jank".to_owned())?
                        .parse::<i64>()
                        .map_err(|e| e.to_string())?;
                    let fr = r
                        .get("frames")
                        .ok_or_else(|| "missing frames".to_owned())?
                        .parse::<i64>()
                        .map_err(|e| e.to_string())?;
                    jank += aj;
                    frames += fr;
                }
                out.push(100.0 * jank as f64 / frames.max(1) as f64);
            }
            Ok(out)
        }
        RowSource::Run { phase, key, scale } => {
            let map = read_out_map(work, phase);
            let raw = map
                .get(key)
                .ok_or_else(|| format!("missing {} in {}.out", key, phase))?;
            let iv = raw.parse::<i64>().map_err(|e| e.to_string())?;
            Ok(vec![iv as f64 / scale])
        }
    }
}

fn local_iso_date() -> String {
    if let Ok(output) = Command::new("date").arg("+%Y-%m-%d").output() {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if s.len() == 10 {
                return s;
            }
        }
    }
    // UTC fallback if `date` is unavailable
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let z = secs.div_euclid(86400) + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}", y, m, d)
}

pub fn run_reference(args: &[String]) -> Result<String, String> {
    if args.len() < 2 {
        return Err(
            "usage: sebtype-perf reference settings|stale|write|compare FILE ...".to_owned(),
        );
    }
    let cmd = args[0].as_str();
    let path = Path::new(&args[1]);
    let specs = ref_rows();

    match cmd {
        "settings" => {
            let (meta, _) = perf_reference::read(path).map_err(|e| e.to_string())?;
            let lines: Vec<String> = meta
                .setting
                .iter()
                .map(|(k, v)| format!("{}={}", k, v))
                .collect();
            Ok(format!("{}\n", lines.join("\n")))
        }
        "stale" => {
            if args.len() < 5 {
                return Err("usage: reference stale FILE DEVICE OS KEYBOARD".to_owned());
            }
            let deps = [
                ("device", args[2].as_str()),
                ("os", args[3].as_str()),
                ("keyboard", args[4].as_str()),
            ];
            let versions: Vec<(&str, &str)> =
                specs.iter().map(|s| (s.name.as_str(), s.version)).collect();
            let why = perf_reference::stale(path, &deps, &versions).map_err(|e| e.to_string())?;
            Ok(format!("{}\n", why.join("\n")))
        }
        "write" => {
            if args.len() < 7 {
                return Err(
                    "usage: reference write FILE DEVICE OS KEYBOARD HARNESS RUN_DIR...".to_owned(),
                );
            }
            let device = &args[2];
            let os = &args[3];
            let keyboard = &args[4];
            let harness = &args[5];
            let dirs: Vec<PathBuf> = args[6..].iter().map(PathBuf::from).collect();
            let (meta, _) = perf_reference::read(path).map_err(|e| e.to_string())?;
            let mut runs_set = BTreeSet::new();
            for d in &dirs {
                let m = read_out_map(d, "en");
                let typed = m
                    .get("typed")
                    .ok_or_else(|| format!("missing typed in {}/en.out", d.display()))?;
                runs_set.insert(typed.matches(',').count() + 1);
            }
            let runs_joined = runs_set
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join("/");
            let measured = vec![
                ("date".to_owned(), local_iso_date()),
                ("harness".to_owned(), harness.clone()),
                (
                    "runs".to_owned(),
                    format!(
                        "{} perf.sh --compare runs, RUNS={}",
                        dirs.len(),
                        runs_joined
                    ),
                ),
            ];
            let depends = vec![
                ("device".to_owned(), device.clone()),
                ("os".to_owned(), os.clone()),
                ("keyboard".to_owned(), keyboard.clone()),
            ];
            let mut out_rows = Vec::with_capacity(specs.len());
            for spec in &specs {
                let mut vals = Vec::new();
                for d in &dirs {
                    vals.extend(eval_row(d, &spec.source)?);
                }
                out_rows.push(RefRow {
                    name: spec.name.clone(),
                    version: spec.version.to_owned(),
                    unit: spec.unit.to_owned(),
                    values: vals,
                    label: spec.label.clone(),
                });
            }
            perf_reference::write(
                path,
                REF_COMMENT,
                &depends,
                &meta.setting,
                &measured,
                &out_rows,
            )
            .map_err(|e| e.to_string())?;
            Ok(String::new())
        }
        "compare" => {
            if args.len() < 3 {
                return Err("usage: reference compare FILE RUN_DIR".to_owned());
            }
            let work = Path::new(&args[2]);
            let (_, stored) = perf_reference::read(path).map_err(|e| e.to_string())?;
            let mut out = String::new();
            for spec in &specs {
                let res = (|| -> Result<(f64, f64, f64, &'static str), String> {
                    let vals = eval_row(work, &spec.source)?;
                    let st = stored
                        .get(&spec.name)
                        .ok_or_else(|| format!("missing stored row {}", spec.name))?;
                    Ok(perf_reference::compare(&vals, &st.values))
                })();
                match res {
                    Ok((s, r, noise, verdict)) => {
                        let _ = writeln!(
                            out,
                            "{}\t{}\t{:.1} {}\t{:.1} {}\t±{:.1} {}\t{}",
                            spec.name,
                            spec.label,
                            s,
                            spec.unit,
                            r,
                            spec.unit,
                            noise,
                            spec.unit,
                            verdict
                        );
                    }
                    Err(_) => {
                        let _ =
                            writeln!(out, "{}\t{}\t–\t–\t–\tnot measured", spec.name, spec.label);
                    }
                }
            }
            let mut crashes: i64 = 0;
            for &(p, _) in REF_SETS {
                let m = read_out_map(work, p);
                if let Some(c) = m.get("crashes") {
                    crashes += c.parse::<i64>().unwrap_or(0);
                }
            }
            let _ = writeln!(out, "crashes\t{}", crashes);
            Ok(out)
        }
        other => Err(format!("unknown reference subcommand: {}", other)),
    }
}

// ---------------------------------------------------------------------------
// table (android/perf/table.py)
// ---------------------------------------------------------------------------

pub fn run_table(work: &Path, results_path: &Path) -> Result<String, String> {
    let results_text = fs::read_to_string(results_path)
        .map_err(|e| format!("{}: {}", results_path.display(), e))?;

    let mut status: HashMap<String, String> = HashMap::new();
    for line in results_text.lines() {
        let (word, rest) = match line.split_once(' ') {
            Some((w, r)) => (w, r),
            None => (line, ""),
        };
        let key = rest.split(':').next().unwrap_or("").trim().to_owned();
        status.insert(key, word.to_owned());
    }

    let out_map = |phase: &str| read_out_map(work, phase);
    let csv_rows = |phase: &str, kind: &str| -> Vec<BTreeMap<String, String>> {
        let p = work.join(format!("{}{}.csv", phase, kind));
        match fs::read_to_string(&p) {
            Ok(t) => parse_csv_dicts(&t),
            Err(_) => Vec::new(),
        }
    };
    let column = |phase: &str, name: &str| -> Vec<f64> {
        csv_rows(phase, "")
            .into_iter()
            .filter_map(|r| {
                let v = r.get(name)?;
                if v.is_empty() || v == "[NULL]" {
                    None
                } else {
                    v.parse::<f64>().ok()
                }
            })
            .collect()
    };
    let fmt_p = |values: &[f64], unit: &str| -> String {
        if values.is_empty() {
            return "–".to_owned();
        }
        let mut v = values.to_vec();
        v.sort_by(|a, b| a.total_cmp(b));
        let med = median(&v);
        let p95_idx = (v.len() - 1).min(py_round_i64(0.95 * (v.len() - 1) as f64) as usize);
        format!("{:.0} / {:.0} {}", med, v[p95_idx], unit)
    };
    let mb = |kb: Option<&String>| -> String {
        match kb {
            Some(s) if !s.is_empty() => {
                let v = s.parse::<i64>().unwrap_or(0);
                format!("{:.0} MB", v as f64 / 1024.0)
            }
            _ => "–".to_owned(),
        }
    };
    fn get_or<'a>(m: &'a HashMap<String, String>, k: &str, def: &'a str) -> &'a str {
        m.get(k).map(String::as_str).unwrap_or(def)
    }

    let mut md = String::new();
    md.push_str("| Metric | Value | Notes |\n");
    md.push_str("|---|---|---|\n");
    let mut row = |metric: &str, value: String, phase: Option<&str>, note: &str| {
        let val = if let Some(ph) = phase {
            let s = status.get(ph).map(String::as_str).unwrap_or("");
            if s == "FAIL" || s == "SKIP" {
                s.to_owned()
            } else if s.is_empty() {
                "not run".to_owned()
            } else {
                value
            }
        } else {
            value
        };
        let _ = writeln!(md, "| {} | {} | {} |", metric, val, note);
    };

    let fo = out_map("first-open");
    let en = out_map("en");
    let zd = out_map("zh-deploy");
    let zh = out_map("zh");
    let ja = out_map("ja");
    let wo = out_map("warm-open");
    let co = out_map("cold-open");
    let sz = out_map("sizes");
    let fast = out_map("fast");
    let long_ = out_map("long");
    let apk = out_map("apk");
    let ja_alone = out_map("ja-alone");
    let unload = out_map("unload");

    row(
        "APK size",
        format!("{} MB", get_or(&apk, "size_mb", "–")),
        Some("apk"),
        "",
    );
    row(
        "Installed: code / internal data / external data",
        format!(
            "{} / {} / {} MB",
            get_or(&sz, "code_mb", "–"),
            get_or(&sz, "data_mb", "–"),
            get_or(&sz, "external_mb", "–")
        ),
        Some("sizes"),
        "after the whole run; Rime's files are internal data since #32 (root shell only: emulator)",
    );
    row(
        "Memory (PSS) idle, first open, EN",
        mb(fo.get("pss_idle_kb")),
        Some("first-open"),
        "",
    );
    row(
        "Memory (PSS) after typing EN",
        mb(en.get("pss_kb")),
        Some("en"),
        "model loaded",
    );
    row(
        "Memory (RSS) peak, first open with Chinese setup",
        mb(zd.get("rss_peak_kb")),
        Some("zh-deploy"),
        "the process's peak RSS (VmHWM): its first open sets 中文 up; RSS counts shared pages in full",
    );
    row(
        "Memory (PSS) after typing 中",
        mb(zh.get("pss_kb")),
        Some("zh"),
        "",
    );
    row(
        "Memory (PSS) after typing 日",
        mb(ja.get("pss_kb")),
        Some("ja"),
        "right after 中: Rime still loaded",
    );
    row(
        "Memory (PSS) in 日 alone",
        mb(ja_alone.get("pss_kb")),
        Some("ja-alone"),
        "only 日: 中 stopped after 中 was left",
    );
    row(
        "Memory (PSS) after fast typing EN",
        mb(fast.get("pss_kb")),
        Some("fast"),
        "right after 中 and 日",
    );
    row(
        "Memory (PSS) idle in EN after that",
        mb(unload.get("pss_kb")),
        Some("unload"),
        "idle engines unloaded",
    );
    row(
        "Memory (PSS) idle, fresh process, EN",
        mb(co.get("pss_idle_kb")),
        Some("cold-open"),
        "",
    );
    row(
        "Keyboard open, first after install",
        format!("{} ms", get_or(&fo, "open_ms", "–")),
        Some("first-open"),
        "field's first frame → keyboard's first frame",
    );
    row(
        "Keyboard open, warm, median / p95",
        format!(
            "{} / {} ms",
            get_or(&wo, "p50_ms", "–"),
            get_or(&wo, "p95_ms", "–")
        ),
        Some("warm-open"),
        &format!(
            "hide, tap the field → keyboard's first frame; n={}",
            get_or(&wo, "n", "0")
        ),
    );
    row(
        "Keyboard open, cold, median / p95",
        format!(
            "{} / {} ms",
            get_or(&co, "p50_ms", "–"),
            get_or(&co, "p95_ms", "–")
        ),
        Some("cold-open"),
        &format!(
            "switch back from another keyboard, process start → keyboard's first frame; n={}",
            get_or(&co, "n", "0")
        ),
    );
    row(
        "Chinese first-run setup (install + Rime check)",
        format!(
            "{} ms (install {} ms), {} files compiled on the device",
            get_or(&zd, "setup_ms", "–"),
            get_or(&zd, "install_ms", "–"),
            get_or(&zd, "built_on_device", "–")
        ),
        Some("zh-deploy"),
        if zd.contains_key("built_on_device") {
            ""
        } else {
            "files compiled: root shell only (emulator)"
        },
    );

    for (lang, d, name) in [("en", &en, "EN"), ("zh", &zh, "中"), ("ja", &ja, "日")] {
        let n = format!("{} keys", get_or(d, "keys", "0"));
        row(
            &format!("{} key handling (main thread), median / p95", name),
            fmt_p(&column(lang, "handle_ms"), "ms"),
            Some(lang),
            &n,
        );
        if lang != "zh" {
            row(
                &format!("{} key → text on screen, median / p95", name),
                fmt_p(&column(lang, "text_ms"), "ms"),
                Some(lang),
                "",
            );
        }
        row(
            &format!("{} key → candidates drawn, median / p95", name),
            fmt_p(&column(lang, "cand_ms"), "ms"),
            Some(lang),
            "frame that drew the last new list before the next key",
        );
        row(
            &format!("{} key → first candidates drawn, median / p95", name),
            fmt_p(&column(lang, "first_ms"), "ms"),
            Some(lang),
            "frame that drew the key's first new list",
        );
        row(
            &format!("{} key → keyboard idle, median / p95", name),
            fmt_p(&column(lang, "settle_ms"), "ms"),
            Some(lang),
            "last keyboard frame before the next key (700 ms apart), incl. key preview animation",
        );
    }

    for (name, ph) in [
        ("EN", "en"),
        ("Fast typing", "fast"),
        ("Long field", "long"),
    ] {
        let job_rows = csv_rows(ph, ".jobs");
        for (job, what) in [
            ("rank", "ranking of the letters typed"),
            ("next", "next words, which a ranking waits behind"),
        ] {
            let times: Vec<f64> = job_rows
                .iter()
                .filter(|r| r.get("job").map(String::as_str) == Some(job))
                .filter_map(|r| r.get("ms").and_then(|s| s.parse::<f64>().ok()))
                .collect();
            row(
                &format!("{}: model's {}, median / p95", name, what),
                fmt_p(&times, "ms"),
                Some(ph),
                &format!("{} done", times.len()),
            );
        }
        let spaces: Vec<BTreeMap<String, String>> = csv_rows(ph, "")
            .into_iter()
            .filter(|r| {
                r.get("space")
                    .map(|s| !s.is_empty() && s != "[NULL]")
                    .unwrap_or(false)
            })
            .collect();
        let cnt = |k: &str| {
            spaces
                .iter()
                .filter(|r| r.get("space").map(String::as_str) == Some(k))
                .count()
        };
        let n_ready = cnt("ready");
        let n_waited = cnt("waited");
        let n_late = cnt("late");
        let n_skipped = cnt("skipped");
        let n_none = cnt("none");
        let model = n_ready + n_waited;
        let pct_str = if spaces.is_empty() {
            String::new()
        } else {
            format!(" ({:.0} %)", 100.0 * model as f64 / spaces.len() as f64)
        };
        row(
            &format!("{}: spaces the model's ranking decided", name),
            format!("{} of {}{}", model, spaces.len(), pct_str),
            Some(ph),
            &format!(
                "ranking ready {}, waited for {}; the decoder's rule: ranking late {}, not waited for {}, none asked {}",
                n_ready, n_waited, n_late, n_skipped, n_none
            ),
        );
        let wait_times: Vec<f64> = spaces
            .iter()
            .filter(|r| matches!(r.get("space").map(String::as_str), Some("waited" | "late")))
            .filter_map(|r| r.get("space_ms").and_then(|s| s.parse::<f64>().ok()))
            .collect();
        row(
            &format!("{}: a space's wait for the ranking, median / p95", name),
            fmt_p(&wait_times, "ms"),
            Some(ph),
            &format!("the {} spaces that waited", n_waited + n_late),
        );
    }

    let zh_jobs = csv_rows("zh", ".jobs");
    for (job, what) in [
        ("zh rank", "order and candidates for the letters typed"),
        ("zh next", "next words"),
        (
            "zh fixes",
            "typo corrections looked up (#478), on the keyboard's thread",
        ),
        ("zh fix", "weighing of the corrections"),
    ] {
        let times: Vec<f64> = zh_jobs
            .iter()
            .filter(|r| r.get("job").map(String::as_str) == Some(job))
            .filter_map(|r| r.get("ms").and_then(|s| s.parse::<f64>().ok()))
            .collect();
        row(
            &format!("中: model's {}, median / p95", what),
            fmt_p(&times, "ms"),
            Some("zh"),
            &format!("{} done; budget 20 ms p95 (#264)", times.len()),
        );
    }

    let zh_spaces = csv_rows("zh-fast", ".spaces");
    let zcnt = |k: &str| {
        zh_spaces
            .iter()
            .filter(|r| r.get("outcome").map(String::as_str) == Some(k))
            .count()
    };
    let z_ready = zcnt("ready");
    let z_waited = zcnt("waited");
    let z_late = zcnt("late");
    let z_skipped = zcnt("skipped");
    let z_wait_times: Vec<f64> = zh_spaces
        .iter()
        .filter(|r| {
            matches!(
                r.get("outcome").map(String::as_str),
                Some("waited" | "late")
            )
        })
        .filter_map(|r| r.get("ms").and_then(|s| s.parse::<f64>().ok()))
        .collect();
    row(
        "中 fast: a space's wait for the model's list, median / p95",
        fmt_p(&z_wait_times, "ms"),
        Some("zh-fast"),
        &format!(
            "60 ms per key, a space 15 ms after its last letter; the {} spaces that waited: the list came {}, not within 100 ms {}; of {} that found the list kept, it had come {}, wasn't expected in time {}",
            z_waited + z_late,
            z_waited,
            z_late,
            zh_spaces.len(),
            z_ready,
            z_skipped
        ),
    );

    for (name, d, ph, note) in [
        ("Fast typing", &fast, "fast", "100 ms per key"),
        (
            "Long field",
            &long_,
            "long",
            "20,000 characters, 100 ms per key",
        ),
    ] {
        let jank: f64 = column(ph, "app_jank").into_iter().sum::<f64>() + 0.0;
        let frames: f64 = column(ph, "frames").into_iter().sum::<f64>() + 0.0;
        row(
            &format!("{}: janky frames keyboard / field (gfxinfo)", name),
            format!(
                "{}% / {}%",
                get_or(d, "ime_janky_pct", "–"),
                get_or(d, "field_janky_pct", "–")
            ),
            Some(ph),
            &format!(
                "{}; p95 frame {} / {} ms",
                note,
                get_or(d, "ime_p95_ms", "–"),
                get_or(d, "field_p95_ms", "–")
            ),
        );
        row(
            &format!("{}: frames late because of the app (frame timeline)", name),
            format!("{:.0} of {:.0}", jank, frames),
            Some(ph),
            "",
        );
        row(
            &format!("{}: key → text on screen, median / p95", name),
            fmt_p(&column(ph, "text_ms"), "ms"),
            Some(ph),
            &format!(
                "{} of {} characters arrived within 5 s",
                get_or(d, "typed", "–"),
                get_or(d, "taps", "–")
            ),
        );
    }

    let crash_val = [
        ("EN", &en),
        ("中", &zh),
        ("日", &ja),
        ("fast", &fast),
        ("long", &long_),
    ]
    .iter()
    .map(|(name, d)| format!("{} {}", name, get_or(d, "crashes", "–")))
    .collect::<Vec<_>>()
    .join(", ");
    row(
        "Keyboard crashes while typing",
        crash_val,
        None,
        "keyboard process restarts during each typing trace",
    );

    let apk_top = work.join("apk-top.txt");
    if apk_top.exists() {
        let text = fs::read_to_string(&apk_top).map_err(|e| e.to_string())?;
        md.push_str("\nBiggest APK entries (compressed):\n\n");
        for line in text.lines() {
            let _ = writeln!(md, "- {}", line.trim());
        }
    }

    Ok(md)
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
            "sebtype-perf-tools-{}-{}-{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn opens_first_warm_and_empty() {
        let d = temp_dir("opens");
        let csv = d.join("opens.csv");
        fs::write(
            &csv,
            "kind,ms\n\"first\",123.4\n\"warm\",40.2\n\"warm\",50.8\n\"warm\",[NULL]\n\"warm\",45.0\n",
        )
        .unwrap();
        assert_eq!(run_opens("first", &csv).unwrap(), "open_ms=123\n");
        assert_eq!(
            run_opens("warm", &csv).unwrap(),
            "n=3\np50_ms=45\np95_ms=51\nmax_ms=51\n"
        );
        assert!(run_opens("cold", &csv).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn textdiff_ok_missing_extra_and_swap() {
        let d = temp_dir("textdiff");
        let f = d.join("field.txt");
        fs::write(&f, "Hello world\n").unwrap();
        assert_eq!(
            run_textdiff("hello world", &f, 0).unwrap(),
            ("ok\n".to_owned(), 0)
        );

        fs::write(&f, "helo world").unwrap();
        let (out, code) = run_textdiff("hello world", &f, 0).unwrap();
        assert_eq!(code, 1);
        assert!(out.contains("missing 'l'"), "got: {out}");

        fs::write(&f, "ehllo").unwrap();
        let (out, code) = run_textdiff("hello", &f, 0).unwrap();
        assert_eq!(code, 1);
        assert!(out.contains("out of order: 'he' became 'eh'"), "got: {out}");

        // Missing filler must not panic on backward slice; reports missing text and exits 1.
        fs::write(&f, "").unwrap();
        let (out, code) = run_textdiff("abc", &f, 1).unwrap();
        assert_eq!(code, 1);
        assert!(
            out.contains("missing") && out.contains("after ''"),
            "got: {out}"
        );

        // CRLF line endings match Python universal newlines (no false extra '\r').
        fs::write(&f, "Hello\r\nworld\r\n").unwrap();
        assert_eq!(
            run_textdiff("hello\nworld", &f, 0).unwrap(),
            ("ok\n".to_owned(), 0)
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn table_missing_frames_formats_positive_zero() {
        let d = temp_dir("table-zero");
        let work = d.join("run");
        fs::create_dir_all(&work).unwrap();
        let results = d.join("results.txt");
        fs::write(&results, "PASS fast: ok\nPASS long: ok\n").unwrap();
        let md = run_table(&work, &results).unwrap();
        assert!(
            md.contains(
                "| Fast typing: frames late because of the app (frame timeline) | 0 of 0 |"
            ),
            "got:\n{md}"
        );
        assert!(!md.contains("-0 of -0"), "got:\n{md}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reference_settings_and_stale_on_real_file() {
        let real = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../android/perf/reference/22011211C.tsv");
        if !real.is_file() {
            return;
        }
        let settings =
            run_reference(&["settings".to_owned(), real.to_string_lossy().into_owned()]).unwrap();
        assert!(settings.contains("IME_PKG=com.google.android.inputmethod.latin"));
        assert!(settings.contains("KEY_ROWS=124 177 232 286"));

        let stale = run_reference(&[
            "stale".to_owned(),
            real.to_string_lossy().into_owned(),
            "22011211C".to_owned(),
            "Redmi/matisse/matisse:12/SP1A.210812.016/V816.0.13.0.ULKCNXM:user/release-keys".to_owned(),
            "com.google.android.inputmethod.latin 18.6.7.1002251336-release-arm64-v8a (versionCode 176071990)".to_owned(),
        ])
        .unwrap();
        assert_eq!(stale, "\n");
    }
}
