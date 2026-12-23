//! Stored reference keyboard numbers, shared by Windows `compare-table` and Linux `perf-compare` (#684).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PerfMeta {
    pub depends: BTreeMap<String, String>,
    pub setting: BTreeMap<String, String>,
    pub measured: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PerfRow {
    pub version: String,
    pub unit: String,
    pub values: Vec<f64>,
    pub label: String,
}

/// Read a reference TSV file into `(meta, rows)`.
pub fn read(path: &Path) -> io::Result<(PerfMeta, BTreeMap<String, PerfRow>)> {
    let text = fs::read_to_string(path)?;
    let mut meta = PerfMeta::default();
    let mut rows = BTreeMap::new();
    for line in text.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let f: Vec<&str> = line.split('\t').collect();
        if f.is_empty() {
            continue;
        }
        match f[0] {
            "depends" if f.len() >= 3 => {
                meta.depends.insert(f[1].to_string(), f[2].to_string());
            }
            "setting" if f.len() >= 3 => {
                meta.setting.insert(f[1].to_string(), f[2].to_string());
            }
            "measured" if f.len() >= 3 => {
                meta.measured.insert(f[1].to_string(), f[2].to_string());
            }
            "row" if f.len() >= 6 => {
                let mut vals = Vec::new();
                for s in f[4].split(',') {
                    let v = s.parse::<f64>().map_err(|e| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("invalid float '{s}' in {}: {e}", path.display()),
                        )
                    })?;
                    vals.push(v);
                }
                rows.insert(
                    f[1].to_string(),
                    PerfRow {
                        version: f[2].to_string(),
                        unit: f[3].to_string(),
                        values: vals,
                        label: f[5].to_string(),
                    },
                );
            }
            _ => {}
        }
    }
    Ok((meta, rows))
}

/// Reasons why the stored reference cannot be compared with (empty when current).
pub fn stale(
    path: &Path,
    depends: &[(&str, &str)],
    versions: &[(&str, &str)],
) -> io::Result<Vec<String>> {
    let (meta, rows) = match read(path) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(vec![format!("no {}", path.display())]);
        }
        Err(e) => return Err(e),
    };
    let mut why = Vec::new();
    for &(k, v) in depends {
        let stored = meta.depends.get(k).map(|s| s.as_str());
        if stored != Some(v) {
            why.push(format!("{k}: stored {}, now {v}", stored.unwrap_or("none")));
        }
    }
    for &(name, version) in versions {
        match rows.get(name) {
            None => why.push(format!("row {name}: not stored")),
            Some(row) if row.version != version => {
                why.push(format!(
                    "row {name}: measured as version {}, now {version}",
                    row.version
                ));
            }
            Some(_) => {}
        }
    }
    Ok(why)
}

/// Format a float like Python's `f"{v:g}"` (6 significant digits, trimmed trailing zeros).
pub fn format_g(v: f64) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0".to_string()
        } else {
            "0".to_string()
        };
    }
    if !v.is_finite() {
        return v.to_string();
    }
    let neg = v.is_sign_negative();
    let abs = v.abs();
    // Use Rust's 5-decimal scientific format (6 significant digits total).
    let sci = format!("{abs:.5e}");
    let (mantissa, exp_str) = sci.split_once('e').unwrap();
    let exp: i32 = exp_str.parse().unwrap();

    let digits: String = mantissa.chars().filter(|&c| c != '.').collect();
    let sign = if neg { "-" } else { "" };

    if (-4..6).contains(&exp) {
        let frac_start = exp + 1; // number of digits before decimal point
        let raw = if frac_start <= 0 {
            format!("0.{}{}", "0".repeat((-frac_start) as usize), digits)
        } else if (frac_start as usize) >= digits.len() {
            format!(
                "{}{}",
                digits,
                "0".repeat(frac_start as usize - digits.len())
            )
        } else {
            let split = frac_start as usize;
            format!("{}.{}", &digits[..split], &digits[split..])
        };
        let trimmed = if raw.contains('.') {
            raw.trim_end_matches('0').trim_end_matches('.')
        } else {
            raw.as_str()
        };
        format!("{sign}{trimmed}")
    } else {
        let trimmed_m = mantissa.trim_end_matches('0').trim_end_matches('.');
        let exp_sign = if exp >= 0 { '+' } else { '-' };
        format!("{sign}{trimmed_m}e{exp_sign}{:02}", exp.abs())
    }
}

pub struct WriteRow<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub unit: &'a str,
    pub values: &'a [f64],
    pub label: &'a str,
}

/// Atomically write a reference TSV file (via `<path>.part`).
pub fn write(
    path: &Path,
    comment: &[&str],
    depends: &[(&str, &str)],
    settings: &[(&str, &str)],
    measured: &[(&str, &str)],
    rows: &[WriteRow<'_>],
) -> io::Result<()> {
    let mut lines: Vec<String> = comment.iter().map(|c| format!("# {c}")).collect();
    for (kind, entries) in [
        ("depends", depends),
        ("setting", settings),
        ("measured", measured),
    ] {
        for &(k, v) in entries {
            lines.push(format!("{kind}\t{k}\t{v}"));
        }
    }
    lines.push("# row\tname\tversion\tunit\tvalues\tlabel".to_string());
    for r in rows {
        let vals: Vec<String> = r.values.iter().map(|&v| format_g(v)).collect();
        lines.push(format!(
            "row\t{}\t{}\t{}\t{}\t{}",
            r.name,
            r.version,
            r.unit,
            vals.join(","),
            r.label
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let part = Path::new(&format!("{}.part", path.display())).to_path_buf();
    let mut content = lines.join("\n");
    content.push('\n');
    fs::write(&part, content)?;
    fs::rename(&part, path)?;
    Ok(())
}

pub fn median(values: &[f64]) -> f64 {
    assert!(!values.is_empty(), "median of empty slice");
    let mut s = values.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let mid = s.len() / 2;
    if s.len() % 2 == 1 {
        s[mid]
    } else {
        (s[mid - 1] + s[mid]) / 2.0
    }
}

pub fn median_low_i64(values: &[i64]) -> i64 {
    assert!(!values.is_empty(), "median_low of empty slice");
    let mut s = values.to_vec();
    s.sort_unstable();
    s[(s.len() - 1) / 2]
}

pub fn min_f64(values: &[f64]) -> f64 {
    values.iter().copied().fold(f64::INFINITY, f64::min)
}

pub fn max_f64(values: &[f64]) -> f64 {
    values.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}

/// Compare lower-is-better SebType runs against stored reference runs.
/// Returns `(sebtype_median, reference_median, noise, "worse" | "same" | "better")`.
pub fn compare(sebtype: &[f64], reference: &[f64]) -> (f64, f64, f64, &'static str) {
    let s = median(sebtype);
    let r = median(reference);
    let noise = (max_f64(sebtype) - min_f64(sebtype)).max(max_f64(reference) - min_f64(reference));
    let word = if s > r + noise {
        "worse"
    } else if s < r - noise {
        "better"
    } else {
        "same"
    };
    (s, r, noise, word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sebtype-tools-perfref-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn format_g_matches_python() {
        assert_eq!(format_g(0.0), "0");
        assert_eq!(format_g(20.3), "20.3");
        assert_eq!(format_g(10.0), "10");
        assert_eq!(format_g(1.6025641025641026), "1.60256");
        assert_eq!(format_g(0.9615384615384616), "0.961538");
        assert_eq!(format_g(251.48), "251.48");
        assert_eq!(format_g(251.594), "251.594");
        assert_eq!(format_g(100000.0), "100000");
        assert_eq!(format_g(1000000.0), "1e+06");
        assert_eq!(format_g(0.0001), "0.0001");
        assert_eq!(format_g(0.00001), "1e-05");
        assert_eq!(format_g(-3.5), "-3.5");
    }

    #[test]
    fn round_trip_and_stale_checks() {
        let d = tmp_dir("roundtrip");
        let path = d.join("ref.tsv");
        let depends = [("device", "22011211C"), ("keyboard", "gboard 18.6.7")];
        write(
            &path,
            &["a comment"],
            &depends,
            &[("KEY_ROWS", "124 177 232 286")],
            &[("date", "2026-11-30")],
            &[WriteRow {
                name: "en-text-p95",
                version: "1",
                unit: "ms",
                values: &[20.3, 27.1, 21.7],
                label: "EN key → text, p95",
            }],
        )
        .unwrap();

        let (meta, rows) = read(&path).unwrap();
        assert_eq!(
            meta.setting.get("KEY_ROWS").map(|s| s.as_str()),
            Some("124 177 232 286")
        );
        assert_eq!(rows["en-text-p95"].values, vec![20.3, 27.1, 21.7]);

        let versions = [("en-text-p95", "1")];
        assert!(stale(&path, &depends, &versions).unwrap().is_empty());

        let new_kb = [("device", "22011211C"), ("keyboard", "gboard 18.7.0")];
        assert_eq!(
            stale(&path, &new_kb, &versions).unwrap(),
            vec!["keyboard: stored gboard 18.6.7, now gboard 18.7.0"]
        );

        assert_eq!(
            stale(&path, &depends, &[("en-text-p95", "2")]).unwrap(),
            vec!["row en-text-p95: measured as version 1, now 2"]
        );

        assert_eq!(
            stale(
                &path,
                &depends,
                &[("en-text-p95", "1"), ("ja-text-p95", "1")]
            )
            .unwrap(),
            vec!["row ja-text-p95: not stored"]
        );

        let missing = d.join("none.tsv");
        assert_eq!(
            stale(&missing, &depends, &versions).unwrap(),
            vec![format!("no {}", missing.display())]
        );

        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn compare_noise_rules() {
        let got = compare(&[22.0], &[20.3, 27.1, 21.7]);
        assert_eq!(got.3, "same");
        assert!((got.2 - 6.8).abs() < 1e-9);
        assert_eq!(compare(&[29.0], &[20.3, 27.1, 21.7]).3, "worse");
        assert_eq!(compare(&[14.0, 15.0], &[20.3, 27.1, 21.7]).3, "better");
        assert_eq!(compare(&[22.0, 40.0], &[21.0, 21.5]).3, "same");
    }
}
