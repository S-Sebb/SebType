//! `perf.sh`'s rows from `perf-sebtype` runs (#659, #666, #789).
//!
//! Port of `pc/linux/perf-compare.py` to Rust.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use chrono::Local;

use crate::perf_reference;

type RunData = BTreeMap<String, String>;

fn load(work: &Path, which: &str, run: usize) -> io::Result<RunData> {
    let path = work.join(format!("sebtype-{which}-{run}.out"));
    let text = fs::read_to_string(&path)?;
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    Ok(map)
}

/// Python `round(x)` (round half to even) for non-negative `x`.
fn py_round(x: f64) -> usize {
    let f = x.floor();
    let frac = x - f;
    let base = f as usize;
    if frac > 0.5 {
        base + 1
    } else if frac < 0.5 {
        base
    } else if base % 2 == 0 {
        base
    } else {
        base + 1
    }
}

fn key_percentile(d: &RunData, lang: &str, p: f64) -> Result<f64, String> {
    let k = format!("{lang}_keys_us");
    let raw = d
        .get(&k)
        .ok_or_else(|| format!("missing key '{k}' in run output"))?;
    let mut v: Vec<i64> = raw
        .split(',')
        .map(|s| {
            s.parse::<i64>()
                .map_err(|e| format!("invalid int '{s}' in {k}: {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if v.is_empty() {
        return Err(format!("empty '{k}'"));
    }
    v.sort_unstable();
    let idx = (v.len() - 1).min(py_round(p * (v.len() - 1) as f64));
    Ok(v[idx] as f64 / 1000.0)
}

fn mb_field(d: &RunData, name: &str) -> Result<f64, String> {
    let raw = d
        .get(name)
        .ok_or_else(|| format!("missing key '{name}' in run output"))?;
    let n: i64 = raw
        .parse()
        .map_err(|e| format!("invalid int '{raw}' in {name}: {e}"))?;
    Ok(n as f64 / 1024.0)
}

fn int_field(d: &RunData, name: &str) -> Result<f64, String> {
    let raw = d
        .get(name)
        .ok_or_else(|| format!("missing key '{name}' in run output"))?;
    let n: i64 = raw
        .parse()
        .map_err(|e| format!("invalid int '{raw}' in {name}: {e}"))?;
    Ok(n as f64)
}

#[derive(Clone, Copy)]
enum Extractor {
    Key(&'static str, f64),
    Mb(&'static str),
    Int(&'static str),
}

impl Extractor {
    fn eval(self, d: &RunData) -> Result<f64, String> {
        match self {
            Extractor::Key(lang, p) => key_percentile(d, lang, p),
            Extractor::Mb(name) => mb_field(d, name),
            Extractor::Int(name) => int_field(d, name),
        }
    }
}

struct ComparedSpec {
    name: &'static str,
    label: &'static str,
    unit: &'static str,
    which: &'static str,
    extractor: Extractor,
}

const COMPARED: &[ComparedSpec] = &[
    ComparedSpec {
        name: "zh-key-p50",
        label: "中文 key → box, p50, Pinyin alone",
        unit: "ms",
        which: "sebtype-pinyin",
        extractor: Extractor::Key("zh", 0.5),
    },
    ComparedSpec {
        name: "zh-key-p95",
        label: "中文 key → box, p95, Pinyin alone",
        unit: "ms",
        which: "sebtype-pinyin",
        extractor: Extractor::Key("zh", 0.95),
    },
    ComparedSpec {
        name: "ja-key-p50",
        label: "日本語 key → box, p50",
        unit: "ms",
        which: "sebtype",
        extractor: Extractor::Key("ja", 0.5),
    },
    ComparedSpec {
        name: "ja-key-p95",
        label: "日本語 key → box, p95",
        unit: "ms",
        which: "sebtype",
        extractor: Extractor::Key("ja", 0.95),
    },
    ComparedSpec {
        name: "rss-start",
        label: "RSS at start",
        unit: "MB",
        which: "sebtype",
        extractor: Extractor::Mb("start_rss_kb"),
    },
    ComparedSpec {
        name: "rss-zh-ja",
        label: "RSS after 中文 and 日本語, without the model",
        unit: "MB",
        which: "sebtype-pinyin",
        extractor: Extractor::Mb("ja_rss_kb"),
    },
    ComparedSpec {
        name: "rss-first-peak",
        label: "Peak RSS, first start (the model loading too)",
        unit: "MB",
        which: "sebtype",
        extractor: Extractor::Mb("first_hwm_kb"),
    },
];

struct ModelSpec {
    name: &'static str,
    label: &'static str,
    unit: &'static str,
    extractor: Extractor,
}

const MODEL_SPECS: &[ModelSpec] = &[
    ModelSpec {
        name: "model-zh-p50",
        label: "中文 key → box, p50",
        unit: "ms",
        extractor: Extractor::Key("zh", 0.5),
    },
    ModelSpec {
        name: "model-zh-p95",
        label: "中文 key → box, p95",
        unit: "ms",
        extractor: Extractor::Key("zh", 0.95),
    },
    ModelSpec {
        name: "model-rss",
        label: "RSS after 中文 and 日本語",
        unit: "MB",
        extractor: Extractor::Mb("ja_rss_kb"),
    },
    ModelSpec {
        name: "model-zh-cpu",
        label: "sebtype-im's CPU time while 中文 is typed",
        unit: "ms",
        extractor: Extractor::Int("zh_cpu_ms"),
    },
];

#[allow(clippy::too_many_arguments)]
pub fn perf_compare_to_writer(
    work: &Path,
    runs: usize,
    baseline: &Path,
    reference: &Path,
    machine: &str,
    commit: &str,
    model_bytes: u64,
    write_baseline: bool,
    out: &mut impl Write,
) -> Result<(), String> {
    let model_mb = model_bytes as f64 / (1024.0 * 1024.0);
    let mut data: BTreeMap<&str, Vec<RunData>> = BTreeMap::new();
    for which in ["sebtype", "sebtype-pinyin"] {
        let mut list = Vec::with_capacity(runs);
        for r in 1..=runs {
            list.push(load(work, which, r).map_err(|e| e.to_string())?);
        }
        data.insert(which, list);
    }

    if reference.is_file() {
        let (_, stored) = perf_reference::read(reference).map_err(|e| e.to_string())?;
        for spec in COMPARED {
            let Some(ref_row) = stored.get(spec.name) else {
                continue;
            };
            let vals: Vec<f64> = data[spec.which]
                .iter()
                .map(|d| spec.extractor.eval(d))
                .collect::<Result<Vec<_>, _>>()?;
            let (ms, mr, noise, verdict) = perf_reference::compare(&vals, &ref_row.values);
            let _ = writeln!(
                out,
                "ref\t{}\t{}\t{ms:.1} {}\t{mr:.1} {}\t±{noise:.1} {}\t{verdict}",
                spec.name, spec.label, spec.unit, spec.unit, spec.unit
            );
        }
    } else {
        let fname = reference
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| reference.display().to_string());
        let _ = writeln!(out, "noref\tno stored reference file {fname} for {machine}");
    }

    let baseline_text = fs::read_to_string(baseline).map_err(|e| e.to_string())?;
    let lines: Vec<Vec<String>> = baseline_text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            l.strip_suffix('\r')
                .unwrap_or(l)
                .split('\t')
                .map(|s| s.to_string())
                .collect()
        })
        .collect();
    let mut base_map: BTreeMap<(String, String), (f64, f64)> = BTreeMap::new();
    for l in &lines {
        if !l[0].starts_with('#') && l.len() >= 4 {
            let v: f64 = l[2]
                .parse()
                .map_err(|e| format!("invalid baseline value '{}': {e}", l[2]))?;
            let n: f64 = l[3]
                .parse()
                .map_err(|e| format!("invalid baseline noise '{}': {e}", l[3]))?;
            base_map.insert((l[0].clone(), l[1].clone()), (v, n));
        }
    }

    let today = Local::now().format("%Y-%m-%d").to_string();
    let mut new_rows: Vec<Vec<String>> = Vec::new();
    for spec in MODEL_SPECS {
        let with_: Vec<f64> = data["sebtype"]
            .iter()
            .map(|d| spec.extractor.eval(d))
            .collect::<Result<Vec<_>, _>>()?;
        let without: Vec<f64> = data["sebtype-pinyin"]
            .iter()
            .map(|d| spec.extractor.eval(d))
            .collect::<Result<Vec<_>, _>>()?;
        let cost: Vec<f64> = with_.iter().zip(without.iter()).map(|(a, b)| a - b).collect();
        let m = perf_reference::median(&cost);
        let mut noise = perf_reference::max_f64(&cost) - perf_reference::min_f64(&cost);
        new_rows.push(vec![
            machine.to_string(),
            spec.name.to_string(),
            format!("{m:.1}"),
            format!("{noise:.1}"),
            today.clone(),
            commit.to_string(),
        ]);
        let (was, verdict) = match base_map.get(&(machine.to_string(), spec.name.to_string())) {
            Some(&(b, bnoise)) => {
                noise = noise.max(bnoise);
                let v = if m > b + noise {
                    "grew"
                } else if m < b - noise {
                    "smaller"
                } else {
                    "same"
                };
                (format!("{b:.1} {}", spec.unit), v)
            }
            None => ("–".to_string(), "no baseline"),
        };
        let _ = writeln!(
            out,
            "model\t{}\t{}\t{:.1} {}\t{:.1} {}\t{m:.1} {}\t{was}\t±{noise:.1} {}\t{verdict}",
            spec.name,
            spec.label,
            perf_reference::median(&with_),
            spec.unit,
            perf_reference::median(&without),
            spec.unit,
            spec.unit,
            spec.unit
        );
    }

    let rss: Vec<f64> = data["sebtype"]
        .iter()
        .zip(data["sebtype-pinyin"].iter())
        .map(|(a, b)| -> Result<f64, String> {
            let ja_a = mb_field(a, "ja_rss_kb")?;
            let ja_b = mb_field(b, "ja_rss_kb")?;
            Ok(ja_a - ja_b)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let loaded = perf_reference::min_f64(&rss) > model_mb;
    let rss_str = rss
        .iter()
        .map(|x| format!("{x:.1}"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        out,
        "loaded\t{rss_str} MB, chinese.sblm {model_mb:.1} MB\t-\t{}",
        if loaded { "yes" } else { "no" }
    );

    if write_baseline && loaded {
        let mut kept: Vec<Vec<String>> = lines
            .into_iter()
            .filter(|l| l[0].starts_with('#') || l[0] != machine)
            .collect();
        kept.extend(new_rows);
        let mut text = String::new();
        for l in kept {
            text.push_str(&l.join("\t"));
            text.push('\n');
        }
        fs::write(baseline, text).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn run(args: &[String]) -> i32 {
    if args.len() < 7 {
        eprintln!(
            "Usage: sebtype-tools perf-compare <work> <runs> <perf-baseline.tsv> <reference.tsv> <machine> <commit> <model-bytes> [write]"
        );
        return 2;
    }
    let work = Path::new(&args[0]);
    let Ok(runs) = args[1].parse::<usize>() else {
        eprintln!("perf-compare: invalid runs '{}'", args[1]);
        return 2;
    };
    let baseline = Path::new(&args[2]);
    let reference = Path::new(&args[3]);
    let machine = &args[4];
    let commit = &args[5];
    let Ok(model_bytes) = args[6].parse::<u64>() else {
        eprintln!("perf-compare: invalid model-bytes '{}'", args[6]);
        return 2;
    };
    let write_baseline = args[7..].iter().any(|a| a == "write");
    let mut stdout = io::stdout();
    match perf_compare_to_writer(
        work,
        runs,
        baseline,
        reference,
        machine,
        commit,
        model_bytes,
        write_baseline,
        &mut stdout,
    ) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("perf-compare: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sebtype-tools-perfcompare-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn perf_compare_no_ref_matches_test_setup_ime() {
        let d = tmp_dir("noref");
        for r in 1..=2 {
            fs::write(
                d.join(format!("sebtype-sebtype-{r}.out")),
                "start_rss_kb=20000\nja_rss_kb=220000\nfirst_hwm_kb=230000\nzh_keys_us=5000,6000\nja_keys_us=3000,4000\nzh_cpu_ms=40\n",
            )
            .unwrap();
            fs::write(
                d.join(format!("sebtype-sebtype-pinyin-{r}.out")),
                "start_rss_kb=20000\nja_rss_kb=60000\nfirst_hwm_kb=70000\nzh_keys_us=1000,1500\nja_keys_us=3000,4000\nzh_cpu_ms=10\n",
            )
            .unwrap();
        }
        let baseline = d.join("perf-baseline.tsv");
        fs::write(
            &baseline,
            "# header\nyanglab16\tmodel-zh-p50\t8.9\t0.4\t2026-11-29\t#675\n",
        )
        .unwrap();

        let mut buf = Vec::new();
        perf_compare_to_writer(
            &d,
            2,
            &baseline,
            &d.join("nonexistent-ref.tsv"),
            "nobara-pc",
            "abc123",
            100_000_000,
            false,
            &mut buf,
        )
        .unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out
            .lines()
            .any(|l| l == "noref\tno stored reference file nonexistent-ref.tsv for nobara-pc"));
        assert!(out.lines().any(|l| l.starts_with("model\tmodel-zh-p50\t")));
        assert!(out
            .lines()
            .any(|l| l.starts_with("loaded\t") && l.ends_with("\tyes")));

        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn perf_compare_with_ref_and_baseline_write() {
        let d = tmp_dir("withref");
        for r in 1..=2 {
            fs::write(
                d.join(format!("sebtype-sebtype-{r}.out")),
                "start_rss_kb=20480\nja_rss_kb=225280\nfirst_hwm_kb=235520\nzh_keys_us=5000,6000\nja_keys_us=1000,1200\nzh_cpu_ms=40\n",
            )
            .unwrap();
            fs::write(
                d.join(format!("sebtype-sebtype-pinyin-{r}.out")),
                "start_rss_kb=20480\nja_rss_kb=61440\nfirst_hwm_kb=71680\nzh_keys_us=1000,1500\nja_keys_us=1000,1200\nzh_cpu_ms=10\n",
            )
            .unwrap();
        }
        let baseline = d.join("perf-baseline.tsv");
        fs::write(
            &baseline,
            "# comment\nyanglab16\tmodel-zh-p50\t8.9\t0.4\t2026-11-29\t#675\nother\tmodel-zh-p50\t1.0\t0.1\t2026-11-29\t#1\n",
        )
        .unwrap();
        let reference = d.join("yanglab16.tsv");
        fs::write(
            &reference,
            "row\tzh-key-p50\t1\tms\t2.2,2.3\tlabel\nrow\trss-start\t1\tMB\t77.0,76.7\tlabel\n",
        )
        .unwrap();

        let mut buf = Vec::new();
        perf_compare_to_writer(
            &d,
            2,
            &baseline,
            &reference,
            "yanglab16",
            "abc123",
            100_000_000,
            true,
            &mut buf,
        )
        .unwrap();
        let out = String::from_utf8(buf).unwrap();
        assert!(out.lines().any(|l| l.starts_with("ref\tzh-key-p50\t")));
        assert!(out.lines().any(|l| l.starts_with("ref\trss-start\t")));
        assert!(out
            .lines()
            .any(|l| l.starts_with("model\tmodel-zh-p50\t") && l.ends_with("\tsmaller")));

        let rewritten = fs::read_to_string(&baseline).unwrap();
        assert!(rewritten.contains("other\tmodel-zh-p50\t1.0"));
        assert!(rewritten.contains("yanglab16\tmodel-zh-p50\t4.0\t0.0\t"));

        let _ = fs::remove_dir_all(&d);
    }
}
