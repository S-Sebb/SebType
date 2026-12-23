//! SebType next to its reference input methods on Windows (#659, #674, #685).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use chrono::Local;

use crate::perf_reference::{self, WriteRow};

struct Pair {
    lang: &'static str,
    ours: &'static str,
    theirs: &'static str,
    ref_name: &'static str,
}

const PAIRS: &[Pair] = &[
    Pair {
        lang: "中文",
        ours: "sebtype-zh",
        theirs: "weixin",
        ref_name: "Weixin IME",
    },
    Pair {
        lang: "日本語",
        ours: "sebtype-ja",
        theirs: "msime",
        ref_name: "Microsoft Japanese IME",
    },
];

struct RowSpec {
    rid: &'static str,
    version: &'static str,
    label: &'static str,
    key: &'static str,
    unit: &'static str,
}

const KEY_ROWS: &[RowSpec] = &[
    RowSpec {
        rid: "key-p50",
        version: "2",
        label: "per key p50, all passes",
        key: "key_p50_ms",
        unit: "ms",
    },
    RowSpec {
        rid: "key-p95",
        version: "2",
        label: "per key p95, all passes",
        key: "key_p95_ms",
        unit: "ms",
    },
    RowSpec {
        rid: "missed",
        version: "2",
        label: "keys missed (no change before the next key), all passes",
        key: "missed_pct",
        unit: "%",
    },
    RowSpec {
        rid: "cold-p50",
        version: "2",
        label: "per key p50, cold first pass",
        key: "cold_key_p50_ms",
        unit: "ms",
    },
    RowSpec {
        rid: "cold-p95",
        version: "2",
        label: "per key p95, cold first pass",
        key: "cold_key_p95_ms",
        unit: "ms",
    },
    RowSpec {
        rid: "cold-missed",
        version: "2",
        label: "keys missed, cold first pass",
        key: "cold_missed_pct",
        unit: "%",
    },
    RowSpec {
        rid: "first-key",
        version: "2",
        label: "first key in a fresh app",
        key: "first_key_ms",
        unit: "ms",
    },
];

const JA_ROWS: &[RowSpec] = &[
    RowSpec {
        rid: "convert-p50",
        version: "2",
        label: "conversion (Space) p50",
        key: "convert_p50_ms",
        unit: "ms",
    },
    RowSpec {
        rid: "convert-p95",
        version: "2",
        label: "conversion (Space) p95",
        key: "convert_p95_ms",
        unit: "ms",
    },
    RowSpec {
        rid: "convert-missed",
        version: "2",
        label: "conversions missed",
        key: "convert_missed_pct",
        unit: "%",
    },
];

const MEMORY_VERSION: &str = "1";

const MISSED: &[(&str, &str, &str)] = &[
    ("missed_pct", "keys", "keys_changed_text"),
    ("cold_missed_pct", "cold_keys", "cold_keys_changed_text"),
    ("convert_missed_pct", "converts", "converts_changed_text"),
];

const DEPENDS: &[&str] = &["device", "windows", "weixin", "msime"];

const COMMENT: &[&str] = &[
    "Weixin IME (中文) and the Microsoft Japanese IME (日本語) on this device, which pc/windows/setup/test-tcsbackend.sh",
    "compares SebType with (#685): each row's value per compare run whose typing step passed (own-process and",
    "both-languages rows: per round). It measures them again (and rewrites this file, to be committed) when a",
    "depends line or a row's version no longer matches, or with PERF_REFERENCE=1 (sebtype-tools compare-table).",
    "app-start-kb: the app's private memory before any input method, the median over the measuring run's compare",
    "runs; every in-app value, SebType's in later runs too, is the app's private memory after typing less it.",
];

fn read_utf8_sig(path: &Path) -> io::Result<String> {
    let text = fs::read_to_string(path)?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

fn list_compare_files(logs: &Path, prefix: &str) -> io::Result<Vec<(String, std::path::PathBuf)>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(logs)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(prefix) && name.ends_with(".txt") {
            entries.push((name, entry.path()));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn runs(
    logs: &Path,
    ime: &str,
    base_kb: i64,
) -> io::Result<BTreeMap<i64, BTreeMap<String, String>>> {
    let results_text = read_utf8_sig(&logs.join("driver-results.txt"))?;
    let results: Vec<&str> = results_text.lines().collect();
    let prefix = format!("compare-{ime}-r");
    let mut out = BTreeMap::new();

    for (name, path) in list_compare_files(logs, &prefix)? {
        let stem = name.strip_suffix(".txt").unwrap_or(&name);
        let pass_prefix = format!("PASS {stem}:");
        if !results.iter().any(|line| line.starts_with(&pass_prefix)) {
            continue;
        }
        let mut values: BTreeMap<String, String> = BTreeMap::new();
        for line in read_utf8_sig(&path)?.lines() {
            if let Some((k, v)) = line.split_once('=') {
                values.entry(k.to_string()).or_insert_with(|| v.to_string());
            }
        }
        for &(key, sent, changed) in MISSED {
            let sent_v = values.get(sent).map(|s| s.as_str()).unwrap_or("0");
            let changed_v = values.get(changed).map(|s| s.as_str()).unwrap_or("");
            if !sent_v.is_empty() && sent_v != "0" && !changed_v.is_empty() {
                let s: f64 = sent_v.parse().map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid int '{sent_v}': {e}"),
                    )
                })?;
                let c: f64 = changed_v.parse().map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid int '{changed_v}': {e}"),
                    )
                })?;
                values.insert(key.to_string(), format!("{}", 100.0 * (1.0 - c / s)));
            }
        }
        if let Some(typed_v) = values
            .get("typed_host_private_kb")
            .filter(|s| !s.is_empty())
        {
            let typed_kb: i64 = typed_v.parse().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid int '{typed_v}': {e}"),
                )
            })?;
            values.insert(
                "in_app_private_kb".to_string(),
                (typed_kb - base_kb).to_string(),
            );
        }
        if let Some((_, run_str)) = stem.rsplit_once("-r") {
            let run_num: i64 = run_str.parse().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid run number in '{stem}': {e}"),
                )
            })?;
            out.insert(run_num, values);
        }
    }
    Ok(out)
}

fn base(logs: &Path) -> io::Result<i64> {
    let mut bases = Vec::new();
    for (name, path) in list_compare_files(logs, "compare-")? {
        if !name.contains("-r") {
            continue;
        }
        for line in read_utf8_sig(&path)?.lines() {
            if let Some((k, v)) = line.split_once('=') {
                if k == "base_host_private_kb" && !v.is_empty() {
                    let n: i64 = v.parse().map_err(|e| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("invalid base_host_private_kb '{v}': {e}"),
                        )
                    })?;
                    bases.push(n);
                }
            }
        }
    }
    if bases.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("no base_host_private_kb found in {}", logs.display()),
        ));
    }
    Ok(perf_reference::median_low_i64(&bases))
}

fn number(run: &BTreeMap<String, String>, key: &str) -> Option<f64> {
    let v: f64 = run.get(key)?.parse().ok()?;
    if v < 0.0 {
        None
    } else {
        Some(v)
    }
}

fn extract_values(rs: &BTreeMap<i64, BTreeMap<String, String>>, key: &str) -> Vec<f64> {
    rs.values().filter_map(|r| number(r, key)).collect()
}

struct MeasuredRow {
    name: String,
    version: &'static str,
    label: String,
    unit: &'static str,
    values: Vec<f64>,
    whose: &'static str,
}

fn measure(logs: &Path, side: usize, base_kb: i64) -> io::Result<Vec<MeasuredRow>> {
    let mut rs = Vec::with_capacity(PAIRS.len());
    for pair in PAIRS {
        let ime = if side == 0 { pair.ours } else { pair.theirs };
        rs.push(runs(logs, ime, base_kb)?);
    }

    let mut rows = Vec::new();
    for (pair, r) in PAIRS.iter().zip(rs.iter()) {
        let lid = &pair.ours[8..]; // "zh" or "ja"
        let specs = KEY_ROWS.iter().chain(if pair.lang == "日本語" {
            JA_ROWS.iter()
        } else {
            [].iter()
        });
        for spec in specs {
            rows.push(MeasuredRow {
                name: format!("{lid}-{}", spec.rid),
                version: spec.version,
                label: format!("{} {}", pair.lang, spec.label),
                unit: spec.unit,
                values: extract_values(r, spec.key),
                whose: pair.ref_name,
            });
        }
        let mut mb = Vec::new();
        for x in r.values() {
            if let Some(v) = x.get("in_app_private_kb") {
                if let Ok(n) = v.parse::<i64>() {
                    mb.push(n as f64 / 1024.0);
                }
            }
        }
        rows.push(MeasuredRow {
            name: format!("{lid}-in-app-memory"),
            version: MEMORY_VERSION,
            label: format!(
                "{} in the app (private, after typing − the app's starting memory)",
                pair.lang
            ),
            unit: "MB",
            values: mb,
            whose: pair.ref_name,
        });
    }

    let zh = &rs[0];
    let ja = &rs[1];
    let kb = |r: &BTreeMap<String, String>, k: &str| -> i64 {
        r.get(k)
            .filter(|s| !s.is_empty())
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0)
    };

    let common_rounds: BTreeSet<i64> = zh.keys().copied().filter(|k| ja.contains_key(k)).collect();
    let mut own = Vec::new();
    let mut total = Vec::new();
    for n in common_rounds {
        let z = &zh[&n];
        let j = &ja[&n];
        let (mine, procs_ok) = if side == 0 {
            let mine = kb(z, "own_private_kb").max(kb(j, "own_private_kb"));
            let ok = !z.get("own_procs").map(|s| s.is_empty()).unwrap_or(true)
                && !j.get("own_procs").map(|s| s.is_empty()).unwrap_or(true);
            (mine, ok)
        } else {
            let mine = kb(z, "own_private_kb") + kb(j, "own_private_kb");
            let ok = !z.get("own_procs").map(|s| s.is_empty()).unwrap_or(true);
            (mine, ok)
        };
        if z.contains_key("in_app_private_kb") && j.contains_key("in_app_private_kb") && procs_ok {
            own.push(mine as f64 / 1024.0);
            total.push(
                (mine + kb(z, "in_app_private_kb") + kb(j, "in_app_private_kb")) as f64 / 1024.0,
            );
        }
    }

    let whose = "the references";
    rows.push(MeasuredRow {
        name: "own-process-memory".to_string(),
        version: MEMORY_VERSION,
        label: "own processes (private): SebType's sebtype-server, Weixin IME's wetype_*"
            .to_string(),
        unit: "MB",
        values: own,
        whose,
    });
    rows.push(MeasuredRow {
        name: "all-languages-memory".to_string(),
        version: MEMORY_VERSION,
        label: "both languages in use: own processes and both in-app parts".to_string(),
        unit: "MB",
        values: total,
        whose,
    });
    Ok(rows)
}

pub fn versions() -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for pair in PAIRS {
        let lid = &pair.ours[8..];
        let specs = KEY_ROWS.iter().chain(if pair.lang == "日本語" {
            JA_ROWS.iter()
        } else {
            [].iter()
        });
        for spec in specs {
            out.push((format!("{lid}-{}", spec.rid), spec.version));
        }
        out.push((format!("{lid}-in-app-memory"), MEMORY_VERSION));
    }
    out.push(("own-process-memory".to_string(), MEMORY_VERSION));
    out.push(("all-languages-memory".to_string(), MEMORY_VERSION));
    out
}

fn cell(values: &[f64], unit: &str) -> String {
    let m = perf_reference::median(values);
    let lo = perf_reference::min_f64(values);
    let hi = perf_reference::max_f64(values);
    format!("{m:.1} {unit} ({lo:.1}–{hi:.1}, {} runs)", values.len())
}

pub fn stale(reference: &Path, depends_vals: &[&str]) -> Result<Vec<String>, String> {
    if depends_vals.len() != DEPENDS.len() {
        return Err(format!(
            "expected {} depends values ({:?}), got {}",
            DEPENDS.len(),
            DEPENDS,
            depends_vals.len()
        ));
    }
    let depends: Vec<(&str, &str)> = DEPENDS
        .iter()
        .copied()
        .zip(depends_vals.iter().copied())
        .collect();
    let vers_owned = versions();
    let vers: Vec<(&str, &str)> = vers_owned.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    perf_reference::stale(reference, &depends, &vers).map_err(|e| e.to_string())
}

pub fn compare_to_writer(
    logs: &Path,
    table: &Path,
    reference: &Path,
    measured: &[&str],
    out: &mut impl Write,
) -> Result<i32, String> {
    let (base_kb, source, stored): (i64, String, BTreeMap<String, Vec<f64>>) = if !measured
        .is_empty()
    {
        if measured.len() != 1 + DEPENDS.len() + 2 {
            return Err(format!(
                "measured mode expects 7 arguments (measured <device> <windows> <weixin> <msime> <harness> <runs>), got {}",
                measured.len()
            ));
        }
        let depends_vals = &measured[1..1 + DEPENDS.len()];
        let harness = measured[1 + DEPENDS.len()];
        let nruns = measured[2 + DEPENDS.len()];
        let depends: Vec<(&str, &str)> = DEPENDS
            .iter()
            .copied()
            .zip(depends_vals.iter().copied())
            .collect();
        let b = base(logs).map_err(|e| e.to_string())?;
        let theirs = measure(logs, 1, b).map_err(|e| e.to_string())?;
        let short: Vec<String> = theirs
            .iter()
            .filter(|r| r.values.len() < 2)
            .map(|r| format!("{} ({})", r.name, r.values.len()))
            .collect();
        if !short.is_empty() {
            let _ = writeln!(
                out,
                "FAIL compare-reference: measured, but {} not written: runs with a value under 2 in {}",
                reference.display(),
                short.join(", ")
            );
        } else {
            let today = Local::now().format("%Y-%m-%d").to_string();
            let b_str = b.to_string();
            let write_rows: Vec<WriteRow<'_>> = theirs
                .iter()
                .map(|r| WriteRow {
                    name: &r.name,
                    version: r.version,
                    unit: r.unit,
                    values: &r.values,
                    label: &r.label,
                })
                .collect();
            perf_reference::write(
                reference,
                COMMENT,
                &depends,
                &[],
                &[
                    ("date", today.as_str()),
                    ("harness", harness),
                    ("runs", nruns),
                    ("app-start-kb", b_str.as_str()),
                ],
                &write_rows,
            )
            .map_err(|e| e.to_string())?;
            let _ = writeln!(
                out,
                "PASS compare-reference: measured; {} rewritten: commit it",
                reference.display()
            );
        }
        let map = theirs.into_iter().map(|r| (r.name, r.values)).collect();
        (b, "measured in this run".to_string(), map)
    } else {
        let (meta, rows) = perf_reference::read(reference).map_err(|e| e.to_string())?;
        let b: i64 = meta
            .measured
            .get("app-start-kb")
            .ok_or_else(|| "reference missing measured app-start-kb".to_string())?
            .parse()
            .map_err(|e| format!("invalid app-start-kb: {e}"))?;
        let date = meta.measured.get("date").map(|s| s.as_str()).unwrap_or("");
        let harness = meta
            .measured
            .get("harness")
            .map(|s| s.as_str())
            .unwrap_or("");
        let nruns = meta.measured.get("runs").map(|s| s.as_str()).unwrap_or("");
        let fname = reference
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| reference.display().to_string());
        let src = format!("stored in {fname} ({date}, harness {harness}, {nruns})");
        let map = rows.into_iter().map(|(k, v)| (k, v.values)).collect();
        (b, src, map)
    };

    let mut worse = false;
    let mut lines = vec![
        format!("The reference's runs: {source}."),
        String::new(),
        "| Row | SebType | Reference | Noise | SebType is |".to_string(),
        "|---|---|---|---|---|".to_string(),
    ];
    for row in measure(logs, 0, base_kb).map_err(|e| e.to_string())? {
        let theirs = stored
            .get(&row.name)
            .ok_or_else(|| format!("missing stored row '{}'", row.name))?;
        if row.values.len() < 2 || theirs.len() < 2 {
            let _ = writeln!(
                out,
                "FAIL compare-{}: {} SebType and {} {} runs with a value, 2 or more each needed",
                row.name,
                row.values.len(),
                theirs.len(),
                row.whose
            );
            lines.push(format!(
                "| {} | {} runs | {} runs | – | not measured |",
                row.label,
                row.values.len(),
                theirs.len()
            ));
            worse = true;
            continue;
        }
        let (a, r, noise, word) = perf_reference::compare(&row.values, theirs);
        if word == "worse" {
            worse = true;
        }
        let _ = writeln!(
            out,
            "{} compare-{}: SebType {a:.1} {}, {} {r:.1} {}, noise {noise:.1} {}: {word}",
            if word == "worse" { "FAIL" } else { "PASS" },
            row.name,
            row.unit,
            row.whose,
            row.unit,
            row.unit
        );
        lines.push(format!(
            "| {} | {} | {} | {noise:.1} {} | {word} |",
            row.label,
            cell(&row.values, row.unit),
            cell(theirs, row.unit),
            row.unit
        ));
    }
    let mut md = lines.join("\n");
    md.push('\n');
    fs::write(table, md).map_err(|e| e.to_string())?;
    Ok(if worse { 1 } else { 0 })
}

pub fn run(args: &[String]) -> i32 {
    if args.first().map(|s| s.as_str()) == Some("stale") {
        if args.len() < 2 {
            eprintln!("Usage: sebtype-tools compare-table stale <reference.tsv> <device> <windows> <weixin> <msime>");
            return 2;
        }
        let ref_path = Path::new(&args[1]);
        let depends_vals: Vec<&str> = args[2..].iter().map(|s| s.as_str()).collect();
        match stale(ref_path, &depends_vals) {
            Ok(lines) => {
                println!("{}", lines.join("\n"));
                0
            }
            Err(e) => {
                eprintln!("compare-table stale: {e}");
                1
            }
        }
    } else if args.len() >= 3 {
        let logs = Path::new(&args[0]);
        let table = Path::new(&args[1]);
        let reference = Path::new(&args[2]);
        let measured: Vec<&str> = args[3..].iter().map(|s| s.as_str()).collect();
        let mut stdout = io::stdout();
        match compare_to_writer(logs, table, reference, &measured, &mut stdout) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("compare-table: {e}");
                1
            }
        }
    } else {
        eprintln!(
            "Usage:\n  sebtype-tools compare-table stale <reference.tsv> <device> <windows> <weixin> <msime>\n  sebtype-tools compare-table <logs> <table.md> <reference.tsv> [measured <device> <windows> <weixin> <msime> <harness> <runs>]"
        );
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const TEST_DEPENDS: [&str; 4] = [
        "TCSBackEnd",
        "build 20348.4052",
        "wetype 3.0.3.11",
        "imjptip 10.0.20348.3692",
    ];

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sebtype-tools-compare-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn compare_run(
        logs: &Path,
        ime: &str,
        r: i32,
        passed: bool,
        key_p50: f64,
        base_kb: i64,
        typed_kb: i64,
    ) {
        let own_procs = if ime == "msime" { "" } else { "server" };
        let own_kb = if ime == "msime" { 0 } else { 102400 };
        let content = format!(
            "\u{feff}base_host_private_kb={base_kb}\n\
             typed_host_private_kb={typed_kb}\n\
             key_p50_ms={key_p50}\n\
             key_p95_ms=9\n\
             keys=100\n\
             keys_changed_text=90\n\
             cold_key_p50_ms=6\n\
             cold_key_p95_ms=10\n\
             cold_keys=30\n\
             cold_keys_changed_text=27\n\
             first_key_ms=40\n\
             converts=20\n\
             converts_changed_text=15\n\
             convert_p50_ms=3\n\
             convert_p95_ms=8\n\
             own_procs={own_procs}\n\
             own_private_kb={own_kb}\n"
        );
        fs::write(logs.join(format!("compare-{ime}-r{r}.txt")), content).unwrap();
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs.join("driver-results.txt"))
            .unwrap();
        writeln!(
            f,
            "{} compare-{ime}-r{r}: x",
            if passed { "PASS" } else { "FAIL" }
        )
        .unwrap();
    }

    #[test]
    fn windows_compare_table_full_suite() {
        let d = tmp_dir("suite");
        let ref_path = d.join("TCSBackEnd.tsv");
        let logs = d.join("measured");
        fs::create_dir_all(&logs).unwrap();

        for r in 1..=3 {
            compare_run(&logs, "sebtype-zh", r, true, 5.0, 70000 + r as i64, 80240);
            compare_run(&logs, "sebtype-ja", r, true, 5.0, 70000, 80240);
            compare_run(&logs, "weixin", r, r != 3, 20.0 + r as f64, 70000, 80240);
            compare_run(&logs, "msime", r, true, 5.0, 73000, 80240);
        }

        let mut buf = Vec::new();
        let code = compare_to_writer(
            &logs,
            &d.join("m.md"),
            &ref_path,
            &[
                "measured",
                TEST_DEPENDS[0],
                TEST_DEPENDS[1],
                TEST_DEPENDS[2],
                TEST_DEPENDS[3],
                "abc123",
                "COMPARE_RUNS=3",
            ],
            &mut buf,
        )
        .unwrap();
        assert_eq!(code, 0);
        let out_str = String::from_utf8(buf).unwrap();
        let lines: Vec<&str> = out_str.lines().collect();
        let (meta, rows) = perf_reference::read(&ref_path).unwrap();
        assert!(lines[0].starts_with("PASS compare-reference"));
        assert_eq!(rows["zh-key-p50"].values, vec![21.0, 22.0]);
        assert_eq!(meta.depends["weixin"], "wetype 3.0.3.11");
        assert_eq!(meta.measured["app-start-kb"], "70000");
        assert_eq!(rows.len(), versions().len());

        assert!(stale(&ref_path, &TEST_DEPENDS).unwrap().is_empty());
        assert_eq!(
            stale(
                &ref_path,
                &[
                    TEST_DEPENDS[0],
                    TEST_DEPENDS[1],
                    "wetype 3.1",
                    TEST_DEPENDS[3]
                ]
            )
            .unwrap(),
            vec!["weixin: stored wetype 3.0.3.11, now wetype 3.1"]
        );
        // Unread versions must error
        assert!(stale(&ref_path, &["TCSBackEnd"]).is_err());

        // SebType alone against stored references
        let alone = d.join("alone");
        fs::create_dir_all(&alone).unwrap();
        for r in 1..=2 {
            compare_run(
                &alone,
                "sebtype-zh",
                r,
                true,
                30.0 + r as f64,
                60000,
                80240 + 1024 * r as i64,
            );
            compare_run(&alone, "sebtype-ja", r, true, 5.0, 60000, 80240);
        }
        compare_run(&alone, "sebtype-zh", 3, false, 99.0, 70000, 80240);

        let mut buf = Vec::new();
        let code = compare_to_writer(&alone, &d.join("a.md"), &ref_path, &[], &mut buf).unwrap();
        let out_str = String::from_utf8(buf).unwrap();
        let by: BTreeMap<&str, &str> = out_str
            .lines()
            .filter_map(|l| l.split_once(':').map(|(k, _)| (k, l)))
            .collect();
        assert_eq!(code, 1);
        assert!(by["FAIL compare-zh-key-p50"]
            .contains("SebType 31.5 ms, Weixin IME 21.5 ms, noise 1.0 ms: worse"));
        assert!(by["FAIL compare-zh-in-app-memory"]
            .contains("SebType 11.5 MB, Weixin IME 10.0 MB, noise 1.0 MB: worse"));
        assert!(fs::read_to_string(d.join("a.md"))
            .unwrap()
            .starts_with("The reference's runs: stored in TCSBackEnd.tsv (20"));

        // Too few reference runs: old file stays untouched
        let few = d.join("few");
        fs::create_dir_all(&few).unwrap();
        for r in 1..=2 {
            compare_run(&few, "sebtype-zh", r, true, 5.0, 70000, 80240);
            compare_run(&few, "sebtype-ja", r, true, 5.0, 70000, 80240);
            compare_run(&few, "weixin", r, r == 1, 5.0, 70000, 80240);
            compare_run(&few, "msime", r, true, 5.0, 70000, 80240);
        }
        let before = fs::read_to_string(&ref_path).unwrap();
        let mut buf = Vec::new();
        let _ = compare_to_writer(
            &few,
            &d.join("f.md"),
            &ref_path,
            &[
                "measured",
                TEST_DEPENDS[0],
                TEST_DEPENDS[1],
                TEST_DEPENDS[2],
                TEST_DEPENDS[3],
                "def456",
                "COMPARE_RUNS=2",
            ],
            &mut buf,
        )
        .unwrap();
        let out_str = String::from_utf8(buf).unwrap();
        assert!(out_str
            .lines()
            .next()
            .unwrap()
            .starts_with("FAIL compare-reference: measured, but"));
        assert_eq!(fs::read_to_string(&ref_path).unwrap(), before);

        let _ = fs::remove_dir_all(&d);
    }
}
