//! Builds SebType's English main dictionary from AOSP's word list, wordfreq, and SCOWL.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use regex::Regex;

use crate::util::repo_root;
use crate::v202::{self, WordEntry};

const CANDIDATES: usize = 200_000;
const SHORT_WORDS: &[&str] = &["ai"];
const FRAGMENTS: &[&str] = &["n't"];
const TEXTING_WORDS: &[&str] = &[
    "u", "ur", "ok", "lol", "omg", "btw", "fyi", "idk", "thx", "tmrw", "lmao", "brb", "ttyl",
    "nvm", "ppl", "cuz", "tbh", "hahaha", "hehe", "xoxo", "bday", "txt", "plz", "ikr", "omw",
    "lmk", "smh",
];
const TEXTING_MAX: u8 = 90;
const LEFT_OUT: &[&str] = &["WOR", "wat"];

fn dict_attrs() -> Vec<(String, String)> {
    vec![
        ("date".into(), "1763164800".into()),
        ("dictionary".into(), "main:en_us".into()),
        ("locale".into(), "en_US".into()),
        ("version".into(), "1".into()),
        (
            "description".into(),
            "English (AOSP words, wordfreq weights, SCOWL-checked modern words)".into(),
        ),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MsgPack {
    Int(u64),
    Str(String),
    Array(Vec<MsgPack>),
    Map(Vec<(MsgPack, MsgPack)>),
}

/// Minimal msgpack reader for wordfreq's `cBpack` files (arrays, maps, strings, small ints).
pub fn decode_msgpack(data: &[u8], mut pos: usize) -> Result<(MsgPack, usize), String> {
    let b = *data
        .get(pos)
        .ok_or_else(|| format!("msgpack: unexpected EOF at {pos}"))?;
    pos += 1;
    if b <= 0x7F {
        return Ok((MsgPack::Int(b as u64), pos));
    }
    if (0xA0..=0xBF).contains(&b) || matches!(b, 0xD9..=0xDB) {
        let len = if b <= 0xBF {
            (b & 0x1F) as usize
        } else {
            let nbytes = match b {
                0xD9 => 1,
                0xDA => 2,
                0xDB => 4,
                _ => unreachable!(),
            };
            let end = pos
                .checked_add(nbytes)
                .ok_or_else(|| format!("msgpack: str len offset overflow at {pos}"))?;
            let slice = data
                .get(pos..end)
                .ok_or_else(|| format!("msgpack: truncated str len at {pos}"))?;
            pos = end;
            let mut n = 0usize;
            for &x in slice {
                n = (n << 8) | (x as usize);
            }
            n
        };
        let end = pos
            .checked_add(len)
            .ok_or_else(|| format!("msgpack: str body offset overflow at {pos}"))?;
        let slice = data
            .get(pos..end)
            .ok_or_else(|| format!("msgpack: truncated str body at {pos}"))?;
        let s = std::str::from_utf8(slice)
            .map_err(|e| format!("msgpack: invalid UTF-8 string: {e}"))?
            .to_string();
        return Ok((MsgPack::Str(s), end));
    }
    if (0x90..=0x9F).contains(&b) || matches!(b, 0xDC | 0xDD) {
        let len = if b <= 0x9F {
            (b & 0x0F) as usize
        } else {
            let nbytes = if b == 0xDC { 2 } else { 4 };
            let end = pos
                .checked_add(nbytes)
                .ok_or_else(|| format!("msgpack: array len offset overflow at {pos}"))?;
            let slice = data
                .get(pos..end)
                .ok_or_else(|| format!("msgpack: truncated array len at {pos}"))?;
            pos = end;
            let mut n = 0usize;
            for &x in slice {
                n = (n << 8) | (x as usize);
            }
            n
        };
        let remaining = data.len().saturating_sub(pos);
        if len > remaining {
            return Err(format!(
                "msgpack: array len {len} exceeds remaining {remaining} bytes"
            ));
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            let (v, np) = decode_msgpack(data, pos)?;
            out.push(v);
            pos = np;
        }
        return Ok((MsgPack::Array(out), pos));
    }
    if (0x80..=0x8F).contains(&b) {
        let len = (b & 0x0F) as usize;
        let remaining = data.len().saturating_sub(pos);
        if len > remaining / 2 {
            return Err(format!(
                "msgpack: map len {len} exceeds remaining {remaining} bytes"
            ));
        }
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            let (k, np) = decode_msgpack(data, pos)?;
            let (v, np2) = decode_msgpack(data, np)?;
            out.push((k, v));
            pos = np2;
        }
        return Ok((MsgPack::Map(out), pos));
    }
    Err(format!("unsupported msgpack type 0x{b:02x}"))
}

fn is_multi_digit_prefix(w: &str) -> bool {
    let mut chars = w.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_digit() {
        return false;
    }
    match chars.next() {
        Some(c) => c.is_ascii_digit() || c == '.' || c == ',',
        None => false,
    }
}

pub fn is_plain_word(w: &str) -> bool {
    let bytes = w.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut apos_seen = false;
    let mut seg_len = 0usize;
    for &b in bytes {
        if b.is_ascii_alphabetic() {
            seg_len += 1;
        } else if b == b'\'' {
            if apos_seen || seg_len == 0 {
                return false;
            }
            apos_seen = true;
            seg_len = 0;
        } else {
            return false;
        }
    }
    seg_len > 0
}

/// Returns ordered `(word, zipf_frequency)` matching `wordfreq_large_en()` in `make_dict.py`.
pub fn wordfreq_large_en(path: &Path) -> Result<Vec<(String, f64)>, String> {
    let f = File::open(path).map_err(|e| format!("open({}): {e}", path.display()))?;
    let mut dec = GzDecoder::new(f);
    let mut raw = Vec::new();
    dec.read_to_end(&mut raw)
        .map_err(|e| format!("gzip decompress({}): {e}", path.display()))?;

    let (root, _) = decode_msgpack(&raw, 0)?;
    let MsgPack::Array(items) = root else {
        return Err("wordfreq root is not an array".to_string());
    };
    let Some(MsgPack::Map(hdr)) = items.first() else {
        return Err("wordfreq header missing".to_string());
    };
    let mut fmt_ok = false;
    let mut ver_ok = false;
    for (k, v) in hdr {
        if k == &MsgPack::Str("format".into()) && v == &MsgPack::Str("cB".into()) {
            fmt_ok = true;
        }
        if k == &MsgPack::Str("version".into()) && v == &MsgPack::Int(1) {
            ver_ok = true;
        }
    }
    if !fmt_ok || !ver_ok {
        return Err(format!("unexpected wordfreq header: {hdr:?}"));
    }

    let mut out: Vec<(String, f64)> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (i, bucket) in items[1..].iter().enumerate() {
        let MsgPack::Array(words) = bucket else {
            return Err(format!("wordfreq bucket {i} is not an array"));
        };
        let zipf = ((9.0 - (i as f64) / 100.0) * 100.0).round_ties_even() / 100.0;
        for wv in words {
            let MsgPack::Str(w) = wv else {
                continue;
            };
            if is_multi_digit_prefix(w) {
                continue;
            }
            if let Some(&idx) = seen.get(w) {
                out[idx].1 = zipf;
            } else {
                seen.insert(w.clone(), out.len());
                out.push((w.clone(), zipf));
            }
        }
    }
    Ok(out)
}

/// Reads AOSP's `.combined.gz` word list into `(file_order_keys, BTreeMap<String, WordEntry>)`.
pub fn read_combined(path: &Path) -> Result<(Vec<String>, BTreeMap<String, WordEntry>), String> {
    let f = File::open(path).map_err(|e| format!("open({}): {e}", path.display()))?;
    let reader = BufReader::new(GzDecoder::new(f));
    let mut order: Vec<String> = Vec::new();
    let mut words: BTreeMap<String, WordEntry> = BTreeMap::new();
    let mut current_word: Option<String> = None;

    for (line_idx, line_res) in reader.lines().enumerate() {
        let line = line_res.map_err(|e| format!("read combined line {}: {e}", line_idx + 1))?;
        if line_idx == 0 {
            continue; // header line
        }
        let mut fields: HashMap<&str, &str> = HashMap::new();
        for kv in line.trim().split(',') {
            if let Some((k, v)) = kv.split_once('=') {
                fields.insert(k, v);
            }
        }
        if line.starts_with(" word=") {
            let w = fields
                .get("word")
                .ok_or_else(|| format!("missing word field at line {}", line_idx + 1))?
                .to_string();
            let freq: u8 = fields
                .get("f")
                .ok_or_else(|| format!("missing f field at line {}", line_idx + 1))?
                .parse()
                .map_err(|e| format!("invalid f at line {}: {e}", line_idx + 1))?;
            let not_a_word = fields.get("not_a_word").copied() == Some("true");
            let offensive = fields.get("possibly_offensive").copied() == Some("true");
            if !words.contains_key(&w) {
                order.push(w.clone());
            }
            words.insert(
                w.clone(),
                WordEntry {
                    freq,
                    not_a_word,
                    offensive,
                    shortcuts: Vec::new(),
                },
            );
            current_word = Some(w);
        } else if line.starts_with("  shortcut=") {
            if let Some(ref w) = current_word {
                let target = fields
                    .get("shortcut")
                    .ok_or_else(|| format!("missing shortcut at line {}", line_idx + 1))?
                    .to_string();
                let f_raw = *fields
                    .get("f")
                    .ok_or_else(|| format!("missing shortcut f at line {}", line_idx + 1))?;
                let sf: u8 = if f_raw == "whitelist" {
                    15
                } else {
                    f_raw
                        .parse()
                        .map_err(|e| format!("invalid shortcut f at line {}: {e}", line_idx + 1))?
                };
                if let Some(entry) = words.get_mut(w) {
                    entry.shortcuts.push((target, sf));
                }
            }
        }
    }
    Ok((order, words))
}

pub fn rescale(src: &HashMap<String, f64>, ref_map: &HashMap<String, u8>) -> HashMap<String, u8> {
    let mut xs: Vec<f64> = Vec::new();
    let mut ys: Vec<u8> = Vec::new();
    for (w, &x) in src {
        if let Some(&y) = ref_map.get(w) {
            xs.push(x);
            ys.push(y);
        }
    }
    xs.sort_by(|a, b| a.total_cmp(b));
    ys.sort_unstable();
    let mut out = HashMap::with_capacity(src.len());
    if ys.is_empty() {
        return out;
    }
    for (w, &s) in src {
        let idx = xs.partition_point(|&x| x < s).min(ys.len() - 1);
        out.insert(w.clone(), ys[idx]);
    }
    out
}

fn capitalize_python(w: &str) -> String {
    let mut chars = w.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = first.to_uppercase().to_string();
    for c in chars {
        out.extend(c.to_lowercase());
    }
    out
}

/// Runs `cmd` while feeding `input` to its stdin on a background thread so large
/// stdin/stdout streams cannot deadlock when pipe buffers fill.
pub fn run_piped_command(
    cmd: &mut Command,
    input: Vec<u8>,
) -> Result<std::process::Output, String> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn command: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("child stdin unavailable")?;
    let writer = std::thread::spawn(move || -> std::io::Result<()> {
        stdin.write_all(&input)?;
        stdin.flush()?;
        drop(stdin);
        Ok(())
    });
    let output = child
        .wait_with_output()
        .map_err(|e| format!("child wait failed: {e}"))?;
    let write_res = writer
        .join()
        .map_err(|_| "child stdin writer thread panicked".to_string())?;
    if !output.status.success() {
        return Err(format!(
            "command failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    write_res.map_err(|e| format!("child stdin write failed: {e}"))?;
    Ok(output)
}

fn run_hunspell(args: &[&str], words: &[String], hunspell_dir: &Path) -> Result<String, String> {
    let dict_arg = format!("{}/en_US-large", hunspell_dir.display());
    let mut cmd = Command::new("hunspell");
    cmd.arg("-d").arg(&dict_arg).args(args);
    let output = run_piped_command(&mut cmd, words.join("\n").into_bytes())
        .map_err(|e| format!("hunspell {e}"))?;
    String::from_utf8(output.stdout).map_err(|e| format!("hunspell stdout invalid UTF-8: {e}"))
}

fn scowl_spellings(
    words: &[String],
    hunspell_dir: &Path,
) -> Result<BTreeMap<String, (String, HashSet<String>)>, String> {
    let dic_path = hunspell_dir.join("en_US-large.dic");
    let dic_text =
        fs::read_to_string(&dic_path).map_err(|e| format!("read({}): {e}", dic_path.display()))?;
    let mut mixed: HashMap<String, String> = HashMap::new();
    for line in dic_text.split('\n').skip(1) {
        let stem = line.split('/').next().unwrap_or("");
        let lower = stem.to_lowercase();
        if stem != lower && stem != capitalize_python(stem) && stem != stem.to_uppercase() {
            mixed.entry(lower).or_insert_with(|| stem.to_string());
        }
    }

    let mut forms_list: Vec<Vec<String>> = Vec::with_capacity(words.len());
    let mut unique_forms: BTreeSet<String> = BTreeSet::new();
    for w in words {
        let mut fs = vec![w.clone(), capitalize_python(w)];
        if let Some(m) = mixed.get(w) {
            fs.push(m.clone());
        }
        for f in &fs {
            unique_forms.insert(f.clone());
        }
        forms_list.push(fs);
    }

    let query_forms: Vec<String> = unique_forms.into_iter().collect();
    let good_stdout = run_hunspell(&["-G"], &query_forms, hunspell_dir)?;
    let good: HashSet<String> = good_stdout.split_whitespace().map(String::from).collect();

    let mut spelling: Vec<(String, String)> = Vec::new();
    for fs in &forms_list {
        if let Some(found) = fs.iter().find(|f| good.contains(*f)) {
            spelling.push((fs[0].clone(), found.clone()));
        }
    }

    let sp_values: Vec<String> = spelling.iter().map(|(_, s)| s.clone()).collect();
    let stem_stdout = run_hunspell(&["-s"], &sp_values, hunspell_dir)?;
    let mut stems_map: HashMap<String, HashSet<String>> = HashMap::new();
    for line in stem_stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(form) = parts.next() else {
            continue;
        };
        let rest: Vec<String> = parts.map(String::from).collect();
        let entry = stems_map.entry(form.to_string()).or_default();
        if rest.is_empty() {
            entry.insert(form.to_string());
        } else {
            for r in rest {
                entry.insert(r);
            }
        }
    }

    let mut out = BTreeMap::new();
    for (w, s) in spelling {
        let st = stems_map.remove(&s).unwrap_or_else(|| {
            let mut set = HashSet::new();
            set.insert(s.clone());
            set
        });
        out.insert(w, (s, st));
    }
    Ok(out)
}

pub fn build_en_dict(
    base_path: &Path,
    wordfreq_path: &Path,
    hunspell_dir: &Path,
    offensive_path: &Path,
    out_dict: &Path,
    out_combined: &Path,
) -> Result<(), String> {
    let (base_order, base) = read_combined(base_path)?;

    let mut ref_map: HashMap<String, u8> = HashMap::new();
    for (w, entry) in &base {
        if !entry.not_a_word && !entry.offensive {
            let lw = w.to_lowercase();
            let cur = ref_map.entry(lw).or_insert(0);
            if entry.freq > *cur {
                *cur = entry.freq;
            }
        }
    }

    let all_wf = wordfreq_large_en(wordfreq_path)?;
    let wf: HashMap<String, f64> = all_wf
        .iter()
        .filter(|(w, _)| is_plain_word(w))
        .map(|(w, z)| (w.clone(), *z))
        .collect();
    let weight = rescale(&wf, &ref_map);

    let mut words = base.clone();
    // Case variants share one wordfreq count: only the base's most frequent variant takes it
    // (iterate in AOSP file order so equal-frequency ties match Python dict order).
    let mut top: HashMap<String, (String, i32)> = HashMap::new();
    for w in &base_order {
        let entry = &base[w];
        let lw = w.to_lowercase();
        if !entry.not_a_word && weight.contains_key(&lw) {
            let f = entry.freq as i32;
            let cur_f = top.get(&lw).map(|(_, cf)| *cf).unwrap_or(-1);
            if f >= cur_f {
                top.insert(lw, (w.clone(), f));
            }
        }
    }
    for (k, (w, _)) in &top {
        if let Some(entry) = words.get_mut(w) {
            entry.freq = weight[k];
        }
    }

    let known: HashSet<String> = base.keys().map(|w| w.to_lowercase()).collect();
    let contractions: HashSet<String> = base
        .keys()
        .filter(|w| w.contains('\'') && !w.to_lowercase().ends_with("'s"))
        .map(|w| w.to_lowercase().replace('\'', ""))
        .collect();

    let candidates: Vec<String> = all_wf
        .iter()
        .take(CANDIDATES)
        .map(|(w, _)| w)
        .filter(|w| {
            wf.contains_key(*w)
                && !known.contains(*w)
                && !contractions.contains(*w)
                && (w.chars().count() > 2 || SHORT_WORDS.contains(&w.as_str()))
                && !FRAGMENTS.contains(&w.as_str())
        })
        .cloned()
        .collect();

    let dic_path = hunspell_dir.join("en_US-large.dic");
    let dic_text =
        fs::read_to_string(&dic_path).map_err(|e| format!("read({}): {e}", dic_path.display()))?;
    let nosuggest: HashSet<String> = dic_text
        .lines()
        .filter_map(|l| {
            let (stem, flags) = l.split_once('/')?;
            if flags.contains('!') {
                Some(stem.to_string())
            } else {
                None
            }
        })
        .collect();

    let mut offensive: HashSet<String> = base
        .iter()
        .filter(|(_, v)| v.offensive)
        .map(|(w, _)| w.to_lowercase())
        .collect();
    let off_text = fs::read_to_string(offensive_path)
        .map_err(|e| format!("read({}): {e}", offensive_path.display()))?;
    for w in off_text.split_whitespace() {
        offensive.insert(w.to_string());
    }

    let added = scowl_spellings(&candidates, hunspell_dir)?;
    let mut added_offensive = 0usize;
    for (w, (spelling, stems)) in &added {
        let flagged = stems.iter().any(|s| nosuggest.contains(s))
            || stems.iter().any(|s| offensive.contains(&s.to_lowercase()))
            || offensive.contains(&spelling.to_lowercase());
        if flagged {
            added_offensive += 1;
        }
        words.insert(
            spelling.clone(),
            WordEntry {
                freq: weight[w],
                not_a_word: false,
                offensive: flagged,
                shortcuts: Vec::new(),
            },
        );
    }

    for &w in TEXTING_WORDS {
        if words.contains_key(w) {
            return Err(format!("texting word {w:?} unexpectedly already in words"));
        }
        let wt = weight
            .get(w)
            .copied()
            .ok_or_else(|| format!("texting word {w:?} missing from wordfreq"))?;
        words.insert(
            w.to_string(),
            WordEntry {
                freq: wt.min(TEXTING_MAX),
                not_a_word: false,
                offensive: false,
                shortcuts: Vec::new(),
            },
        );
    }

    let reweighted = base
        .iter()
        .filter(|(w, bv)| words.get(*w) != Some(*bv))
        .count();
    eprintln!(
        "base words {}, reweighted {}, added {} ({} marked offensive), total {}",
        base.len(),
        reweighted,
        added.len(),
        added_offensive,
        words.len()
    );

    for &w in LEFT_OUT {
        words.remove(w);
    }

    let attrs = dict_attrs();
    let data = v202::encode(&attrs, &words);
    if let Some(p) = out_dict.parent() {
        if !p.as_os_str().is_empty() {
            fs::create_dir_all(p).map_err(|e| format!("create_dir_all({}): {e}", p.display()))?;
        }
    }
    fs::write(out_dict, &data).map_err(|e| format!("write({}): {e}", out_dict.display()))?;

    if let Some(p) = out_combined.parent() {
        if !p.as_os_str().is_empty() {
            fs::create_dir_all(p).map_err(|e| format!("create_dir_all({}): {e}", p.display()))?;
        }
    }
    let out_file = File::create(out_combined)
        .map_err(|e| format!("create({}): {e}", out_combined.display()))?;
    let mut gz = GzEncoder::new(out_file, Compression::default());
    let hdr_line = attrs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(",");
    writeln!(gz, "{hdr_line}").map_err(|e| format!("write combined header: {e}"))?;

    let mut sorted_words: Vec<(&String, &WordEntry)> = words.iter().collect();
    sorted_words.sort_by(|a, b| b.1.freq.cmp(&a.1.freq).then_with(|| a.0.cmp(b.0)));
    for (w, entry) in sorted_words {
        write!(gz, " word={w},f={}", entry.freq).map_err(|e| format!("write combined: {e}"))?;
        if entry.not_a_word {
            write!(gz, ",not_a_word=true").map_err(|e| format!("write combined: {e}"))?;
        }
        if entry.offensive {
            write!(gz, ",possibly_offensive=true").map_err(|e| format!("write combined: {e}"))?;
        }
        writeln!(gz).map_err(|e| format!("write combined: {e}"))?;
        for (target, sf) in &entry.shortcuts {
            if *sf == 15 {
                writeln!(gz, "  shortcut={target},f=whitelist")
            } else {
                writeln!(gz, "  shortcut={target},f={sf}")
            }
            .map_err(|e| format!("write combined shortcut: {e}"))?;
        }
    }
    gz.finish()
        .map_err(|e| format!("finish combined.gz: {e}"))?;
    Ok(())
}

/// Runs the dictionary-only English benchmark (#40).
pub fn run_bench(
    chat_path: &Path,
    misspellings_path: &Path,
    dicts: &[PathBuf],
) -> Result<(), String> {
    if dicts.is_empty() {
        return Err("en-bench requires at least one dictionary path".to_string());
    }
    let toks = chat_tokens(chat_path, 20_000)?;
    let base = load_bench_dict(&dicts[0])?;

    let miss_text = fs::read_to_string(misspellings_path)
        .map_err(|e| format!("read({}): {e}", misspellings_path.display()))?;
    let typos: Vec<String> = miss_text
        .lines()
        .filter_map(|l| {
            let (left, _) = l.split_once("->")?;
            let t = left.trim();
            if !t.is_empty() && t.chars().all(|c| c.is_alphabetic()) {
                let lw = t.to_lowercase();
                if !base.contains_key(&lw) {
                    return Some(lw);
                }
            }
            None
        })
        .collect();

    println!(
        "{:<40} {:>7} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
        "dictionary", "words", "cover", "p2top1", "p2top3", "p3top1", "p3top3", "typos_ok"
    );
    for (idx, path) in dicts.iter().enumerate() {
        let owned;
        let d = if idx == 0 {
            &base
        } else {
            owned = load_bench_dict(path)?;
            &owned
        };
        let r = evaluate_bench(d, &toks, &typos);
        println!(
            "{:<40} {:>7} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1}",
            path.display().to_string(),
            d.len(),
            100.0 * r[0],
            100.0 * r[1],
            100.0 * r[2],
            100.0 * r[3],
            100.0 * r[4],
            100.0 * r[5],
        );
    }
    Ok(())
}

fn load_bench_dict(path: &Path) -> Result<HashMap<String, u8>, String> {
    let data = fs::read(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    let (_, words) = v202::decode(&data)?;
    let mut d: HashMap<String, u8> = HashMap::new();
    for (w, entry) in words {
        if !entry.not_a_word && !entry.offensive {
            let lw = w.to_lowercase();
            let cur = d.entry(lw).or_insert(0);
            if entry.freq > *cur {
                *cur = entry.freq;
            }
        }
    }
    Ok(d)
}

/// Exact CPython 3 MT19937 `random.Random(seed).randrange(0, n)` implementation so
/// `en-bench` samples the identical 20,000-token window as `bench.py`.
pub fn python_mt19937_randrange(seed: u32, n: u64) -> u64 {
    const N: usize = 624;
    const M: usize = 397;
    const MATRIX_A: u32 = 0x9908_B0DF;
    const UPPER_MASK: u32 = 0x8000_0000;
    const LOWER_MASK: u32 = 0x7FFF_FFFF;

    if n <= 1 {
        return 0;
    }

    // init_genrand(19650218)
    let mut mt = [0u32; N];
    mt[0] = 19_650_218;
    for i in 1..N {
        mt[i] = 1_812_433_253u32
            .wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30))
            .wrapping_add(i as u32);
    }

    // init_by_array(&[seed]) (CPython _randommodule.c: non-zero u32 seed => 1-element key)
    let key = [seed];
    let mut i = 1usize;
    let mut j = 0usize;
    for _ in 0..N.max(key.len()) {
        mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1_664_525))
            .wrapping_add(key[j])
            .wrapping_add(j as u32);
        i += 1;
        j += 1;
        if i >= N {
            mt[0] = mt[N - 1];
            i = 1;
        }
        if j >= key.len() {
            j = 0;
        }
    }
    for _ in 0..(N - 1) {
        mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1_566_083_941))
            .wrapping_sub(i as u32);
        i += 1;
        if i >= N {
            mt[0] = mt[N - 1];
            i = 1;
        }
    }
    mt[0] = UPPER_MASK;

    let mut index = N;
    let mut genrand_int32 = || -> u32 {
        if index >= N {
            for kk in 0..(N - M) {
                let y = (mt[kk] & UPPER_MASK) | (mt[kk + 1] & LOWER_MASK);
                mt[kk] = mt[kk + M] ^ (y >> 1) ^ if (y & 1) != 0 { MATRIX_A } else { 0 };
            }
            for kk in (N - M)..(N - 1) {
                let y = (mt[kk] & UPPER_MASK) | (mt[kk + 1] & LOWER_MASK);
                mt[kk] = mt[kk + M - N] ^ (y >> 1) ^ if (y & 1) != 0 { MATRIX_A } else { 0 };
            }
            let y = (mt[N - 1] & UPPER_MASK) | (mt[0] & LOWER_MASK);
            mt[N - 1] = mt[M - 1] ^ (y >> 1) ^ if (y & 1) != 0 { MATRIX_A } else { 0 };
            index = 0;
        }
        let mut y = mt[index];
        index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9D2C_5680;
        y ^= (y << 15) & 0xEFC6_0000;
        y ^= y >> 18;
        y
    };

    // CPython Random._randbelow_with_getrandbits(n)
    let k = 64 - n.leading_zeros();
    loop {
        let r = if k <= 32 {
            (genrand_int32() >> (32 - k)) as u64
        } else {
            let lo = genrand_int32() as u64;
            let hi = (genrand_int32() >> (64 - k)) as u64;
            lo | (hi << 32)
        };
        if r < n {
            return r;
        }
    }
}

fn chat_tokens(path: &Path, n: usize) -> Result<Vec<String>, String> {
    let f = File::open(path).map_err(|e| format!("open({}): {e}", path.display()))?;
    let reader = BufReader::new(GzDecoder::new(f));
    let word_re = Regex::new(r"[A-Za-z]+(?:'[A-Za-z]+)?").unwrap();
    let mut toks = Vec::new();
    for line_res in reader.lines() {
        let line = line_res.map_err(|e| format!("read chat jsonl: {e}"))?;
        let val: serde_json::Value =
            serde_json::from_str(&line).map_err(|e| format!("chat jsonl parse: {e}"))?;
        if val.get("lang").and_then(|v| v.as_str()) == Some("en") {
            if let Some(text) = val.get("text").and_then(|v| v.as_str()) {
                for m in word_re.find_iter(text) {
                    toks.push(m.as_str().to_lowercase());
                }
            }
        }
    }
    let limit = toks.len().saturating_sub(n).max(1) as u64;
    let start = python_mt19937_randrange(40, limit) as usize;
    let end = (start + n).min(toks.len());
    Ok(toks[start..end].to_vec())
}

fn evaluate_bench(d: &HashMap<String, u8>, toks: &[String], typos: &[String]) -> [f64; 6] {
    let mut words: Vec<&String> = d.keys().collect();
    words.sort();
    let mut cache: HashMap<String, Vec<String>> = HashMap::new();

    let mut top3 = |p: &str| -> Vec<String> {
        if let Some(hit) = cache.get(p) {
            return hit.clone();
        }
        let i = words.partition_point(|w| w.as_str() < p);
        let mut upper = String::with_capacity(p.len() + 4);
        upper.push_str(p);
        upper.push('\u{FFFD}');
        let j = words.partition_point(|w| w.as_str() < upper.as_str());
        let mut cands: Vec<&String> = words[i..j].to_vec();
        cands.sort_by(|a, b| d[*b].cmp(&d[*a]).then_with(|| a.cmp(b)));
        let res: Vec<String> = cands.into_iter().take(3).cloned().collect();
        cache.insert(p.to_string(), res.clone());
        res
    };

    let multi: Vec<&String> = toks.iter().filter(|t| t.len() > 1).collect();
    let coverage = if multi.is_empty() {
        0.0
    } else {
        multi.iter().filter(|t| d.contains_key(t.as_str())).count() as f64 / multi.len() as f64
    };

    let mut res = [coverage, 0.0, 0.0, 0.0, 0.0, 0.0];
    for (idx, k) in [2usize, 3].into_iter().enumerate() {
        let long: Vec<&String> = toks.iter().filter(|t| t.len() > k).collect();
        if !long.is_empty() {
            let mut top1_hits = 0usize;
            let mut top3_hits = 0usize;
            for t in &long {
                let c = top3(&t[..k]);
                if c.first().map(|s| s.as_str()) == Some(t.as_str()) {
                    top1_hits += 1;
                }
                if c.iter().any(|s| s.as_str() == t.as_str()) {
                    top3_hits += 1;
                }
            }
            res[1 + idx * 2] = top1_hits as f64 / long.len() as f64;
            res[2 + idx * 2] = top3_hits as f64 / long.len() as f64;
        }
    }
    res[5] = if typos.is_empty() {
        0.0
    } else {
        typos.iter().filter(|t| d.contains_key(t.as_str())).count() as f64 / typos.len() as f64
    };
    res
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    let mut positional: Vec<String> = Vec::new();
    let mut offensive_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--offensive" {
            i += 1;
            let val = args.get(i).ok_or("--offensive requires a path")?;
            offensive_path = Some(PathBuf::from(val));
        } else {
            positional.push(args[i].clone());
        }
        i += 1;
    }
    if positional.len() != 5 {
        return Err(
            "usage: sebtype-data en-dict [--offensive FILE] BASE WORDFREQ_MSGPACK_GZ SCOWL_HUNSPELL_DIR OUT_DICT OUT_COMBINED_GZ"
                .to_string(),
        );
    }
    let off = offensive_path.unwrap_or_else(|| repo_root().join("data/en-dict/offensive.txt"));
    build_en_dict(
        Path::new(&positional[0]),
        Path::new(&positional[1]),
        Path::new(&positional[2]),
        &off,
        Path::new(&positional[3]),
        Path::new(&positional[4]),
    )
}

pub fn run_bench_cli(args: &[String]) -> Result<(), String> {
    if args.len() < 3 {
        return Err(
            "usage: sebtype-data en-bench CHAT_PROMPTS_JSONL_GZ MISSPELLINGS_TXT DICT..."
                .to_string(),
        );
    }
    let dicts: Vec<PathBuf> = args[2..].iter().map(PathBuf::from).collect();
    run_bench(Path::new(&args[0]), Path::new(&args[1]), &dicts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_msgpack_rejects_oversized_and_truncated_lengths() {
        // array32 claiming u32::MAX elements with no payload
        assert!(decode_msgpack(&[0xDD, 0xFF, 0xFF, 0xFF, 0xFF], 0).is_err());
        // fixmap claiming 2 entries with only 2 bytes remaining
        assert!(decode_msgpack(&[0x82, 0x01, 0x02], 0).is_err());
        // str32 claiming u32::MAX bytes
        assert!(decode_msgpack(&[0xDB, 0xFF, 0xFF, 0xFF, 0xFF], 0).is_err());
    }
}
