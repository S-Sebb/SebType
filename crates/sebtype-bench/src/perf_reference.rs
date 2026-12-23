//! Reference keyboard stored numbers (`tools/perf_reference.py`, #684).

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;

use crate::py_compat::{median, py_fmt_g};

#[derive(Debug, Clone, PartialEq)]
pub struct RefRow {
    pub name: String,
    pub version: String,
    pub unit: String,
    pub values: Vec<f64>,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RefMeta {
    pub depends: Vec<(String, String)>,
    pub setting: Vec<(String, String)>,
    pub measured: Vec<(String, String)>,
}

impl RefMeta {
    pub fn depends_get(&self, key: &str) -> Option<&str> {
        self.depends
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn setting_get(&self, key: &str) -> Option<&str> {
        self.setting
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn measured_get(&self, key: &str) -> Option<&str> {
        self.measured
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

pub fn read(path: &Path) -> io::Result<(RefMeta, HashMap<String, RefRow>)> {
    let text = fs::read_to_string(path)?;
    let mut meta = RefMeta::default();
    let mut rows = HashMap::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let f: Vec<&str> = line.split('\t').collect();
        match f.first().copied().unwrap_or("") {
            "depends" if f.len() >= 3 => {
                upsert(&mut meta.depends, f[1], f[2]);
            }
            "setting" if f.len() >= 3 => {
                upsert(&mut meta.setting, f[1], f[2]);
            }
            "measured" if f.len() >= 3 => {
                upsert(&mut meta.measured, f[1], f[2]);
            }
            "row" if f.len() >= 6 => {
                let mut vals = Vec::new();
                for tok in f[4].split(',') {
                    let v = tok.parse::<f64>().map_err(|e| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("invalid float {tok:?} in {}: {e}", path.display()),
                        )
                    })?;
                    vals.push(v);
                }
                rows.insert(
                    f[1].to_owned(),
                    RefRow {
                        name: f[1].to_owned(),
                        version: f[2].to_owned(),
                        unit: f[3].to_owned(),
                        values: vals,
                        label: f[5].to_owned(),
                    },
                );
            }
            _ => {}
        }
    }
    Ok((meta, rows))
}

fn upsert(list: &mut Vec<(String, String)>, k: &str, v: &str) {
    if let Some(entry) = list.iter_mut().find(|(ek, _)| ek == k) {
        entry.1 = v.to_owned();
    } else {
        list.push((k.to_owned(), v.to_owned()));
    }
}

pub fn stale(
    path: &Path,
    depends: &[(&str, &str)],
    versions: &[(&str, &str)],
) -> io::Result<Vec<String>> {
    let (meta, rows) = match read(path) {
        Ok(x) => x,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(vec![format!("no {}", path.display())]);
        }
        Err(e) => return Err(e),
    };
    let mut why = Vec::new();
    for &(k, v) in depends {
        let stored = meta.depends_get(k);
        if stored != Some(v) {
            why.push(format!(
                "{}: stored {}, now {}",
                k,
                stored.unwrap_or("none"),
                v
            ));
        }
    }
    for &(name, version) in versions {
        match rows.get(name) {
            None => why.push(format!("row {}: not stored", name)),
            Some(row) if row.version != version => {
                why.push(format!(
                    "row {}: measured as version {}, now {}",
                    name, row.version, version
                ));
            }
            Some(_) => {}
        }
    }
    Ok(why)
}

pub fn write(
    path: &Path,
    comment: &[&str],
    depends: &[(String, String)],
    settings: &[(String, String)],
    measured: &[(String, String)],
    rows: &[RefRow],
) -> io::Result<()> {
    let mut lines = Vec::new();
    for c in comment {
        lines.push(format!("# {}", c));
    }
    for (kind, entries) in [
        ("depends", depends),
        ("setting", settings),
        ("measured", measured),
    ] {
        for (k, v) in entries {
            lines.push(format!("{}\t{}\t{}", kind, k, v));
        }
    }
    lines.push("# row\tname\tversion\tunit\tvalues\tlabel".to_owned());
    for row in rows {
        let vals = row
            .values
            .iter()
            .map(|&v| py_fmt_g(v))
            .collect::<Vec<_>>()
            .join(",");
        lines.push(format!(
            "row\t{}\t{}\t{}\t{}\t{}",
            row.name, row.version, row.unit, vals, row.label
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let part = format!("{}.part", path.display());
    let mut content = lines.join("\n");
    content.push('\n');
    fs::write(&part, content)?;
    fs::rename(&part, path)?;
    Ok(())
}

/// Medians of each side's values, lower is better:
/// `(sebtype_median, reference_median, noise, "worse" | "same" | "better")`.
pub fn compare(sebtype: &[f64], reference: &[f64]) -> (f64, f64, f64, &'static str) {
    let s = median(sebtype);
    let r = median(reference);
    let spread = |xs: &[f64]| {
        let min = xs.iter().copied().fold(f64::INFINITY, f64::min);
        let max = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        max - min
    };
    let noise = spread(sebtype).max(spread(reference));
    let verdict = if s > r + noise {
        "worse"
    } else if s < r - noise {
        "better"
    } else {
        "same"
    };
    (s, r, noise, verdict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sebtype-perf-ref-{}-{}-{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Verifies `perf_reference` round-trip, staleness checks, and comparison formatting (#684).
    #[test]
    fn perf_reference_round_trip_stale_and_compare() {
        let d = temp_dir("core");
        let path = d.join("ref.tsv");
        let depends = vec![
            ("device".to_owned(), "22011211C".to_owned()),
            ("keyboard".to_owned(), "gboard 18.6.7".to_owned()),
        ];
        write(
            &path,
            &["a comment"],
            &depends,
            &[("KEY_ROWS".to_owned(), "124 177 232 286".to_owned())],
            &[("date".to_owned(), "2026-11-30".to_owned())],
            &[RefRow {
                name: "en-text-p95".to_owned(),
                version: "1".to_owned(),
                unit: "ms".to_owned(),
                values: vec![20.3, 27.1, 21.7],
                label: "EN key → text, p95".to_owned(),
            }],
        )
        .unwrap();

        let (meta, rows) = read(&path).unwrap();
        assert_eq!(meta.setting_get("KEY_ROWS"), Some("124 177 232 286"));
        assert_eq!(rows["en-text-p95"].values, vec![20.3, 27.1, 21.7]);

        let dep_refs = [("device", "22011211C"), ("keyboard", "gboard 18.6.7")];
        let versions = [("en-text-p95", "1")];
        assert_eq!(
            stale(&path, &dep_refs, &versions).unwrap(),
            Vec::<String>::new()
        );

        let dep_new_kb = [("device", "22011211C"), ("keyboard", "gboard 18.7.0")];
        assert_eq!(
            stale(&path, &dep_new_kb, &versions).unwrap(),
            vec!["keyboard: stored gboard 18.6.7, now gboard 18.7.0"]
        );

        assert_eq!(
            stale(&path, &dep_refs, &[("en-text-p95", "2")]).unwrap(),
            vec!["row en-text-p95: measured as version 1, now 2"]
        );

        assert_eq!(
            stale(
                &path,
                &dep_refs,
                &[("en-text-p95", "1"), ("ja-text-p95", "1")]
            )
            .unwrap(),
            vec!["row ja-text-p95: not stored"]
        );

        let missing = d.join("none.tsv");
        assert_eq!(
            stale(&missing, &dep_refs, &versions).unwrap(),
            vec![format!("no {}", missing.display())]
        );

        // The noise is the larger spread of either side: SebType worse only past it
        let got = compare(&[22.0], &[20.3, 27.1, 21.7]);
        assert_eq!(got.3, "same");
        assert!((got.2 - 6.8).abs() < 1e-9);
        assert_eq!(compare(&[29.0], &[20.3, 27.1, 21.7]).3, "worse");
        assert_eq!(compare(&[14.0, 15.0], &[20.3, 27.1, 21.7]).3, "better");
        assert_eq!(compare(&[22.0, 40.0], &[21.0, 21.5]).3, "same");

        let _ = fs::remove_dir_all(&d);
    }
}
