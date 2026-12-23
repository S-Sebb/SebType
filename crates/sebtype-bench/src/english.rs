//! Shared English evaluation harness driver (`english-core`, `english-sebtype`). Apache-2.0, SebType.

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::time::Instant;

use crate::{split_fields, unescape_newlines};

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub context: String,
    pub typed: String,
    pub target: String,
    pub xs: Vec<i32>,
    pub ys: Vec<i32>,
    pub note: String,
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub strip: Vec<String>,
    pub committed: String,
}

pub trait EnglishStack {
    fn run(&mut self, item: &Item) -> Result<Output, String>;
    fn begin(&mut self, _item: &Item) -> Result<(), String> {
        Ok(())
    }
    fn session_mode(&self) -> bool {
        false
    }
    fn forget(&mut self) {}
    fn commit_turn(&mut self, _item: &Item, _send: bool) -> Result<Output, String> {
        Ok(Output::default())
    }
    fn end_verify(&mut self) {}
}

struct SessionNote {
    session_id: String,
    action: String,
    send: bool,
}

impl Default for SessionNote {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            action: "verify".to_owned(),
            send: true,
        }
    }
}

fn parse_session_note(note: &str) -> SessionNote {
    let mut sn = SessionNote::default();
    if note.is_empty() {
        return sn;
    }
    for tok in note.split(';') {
        if let Some(rest) = tok.strip_prefix("s=") {
            sn.session_id = rest.to_owned();
        } else if let Some(rest) = tok.strip_prefix("send=") {
            sn.send = rest != "0";
        } else if let Some(rest) = tok.strip_prefix("action=") {
            sn.action = rest.to_owned();
        }
    }
    sn
}

fn parse_numbers(s: &str) -> Result<Vec<i32>, String> {
    if s.is_empty() {
        return Ok(Vec::new());
    }
    s.split(',')
        .map(|part| {
            part.parse::<i32>()
                .map_err(|e| format!("bad touch coordinate '{part}': {e}"))
        })
        .collect()
}

pub fn run_english_harness(
    args: &[String],
    make_stack: impl FnOnce(&[String]) -> Result<Box<dyn EnglishStack>, String>,
) -> i32 {
    if args.len() < 4 {
        eprintln!("usage: english-harness SET.tsv OUT.tsv STACK_ARG...");
        return 2;
    }
    let in_file = match File::open(&args[1]) {
        Ok(f) => f,
        Err(_) => {
            eprintln!("english-harness: can't open {} or {}", args[1], args[2]);
            return 1;
        }
    };
    let out_file = match File::create(&args[2]) {
        Ok(f) => f,
        Err(_) => {
            eprintln!("english-harness: can't open {} or {}", args[1], args[2]);
            return 1;
        }
    };
    let mut stack = match make_stack(&args[3..]) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("english-harness: {e}");
            return 1;
        }
    };

    let reader = BufReader::new(in_file);
    let mut out = BufWriter::new(out_file);
    let session_mode = stack.session_mode();
    let mut prev_session = String::new();
    let mut session_failed = false;
    let mut setup_failures = 0usize;

    for line_res in reader.lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                eprintln!("english-harness: read error: {e}");
                return 1;
            }
        };
        if line.is_empty() {
            continue;
        }
        let f = split_fields(&line, '\t');
        if f.len() < 3 {
            continue;
        }
        let mut item = Item {
            context: unescape_newlines(&f[0]),
            typed: f[1].clone(),
            target: f[2].clone(),
            xs: Vec::new(),
            ys: Vec::new(),
            note: if f.len() > 5 {
                f[5].clone()
            } else {
                String::new()
            },
        };
        if !item.typed.is_empty() && f.len() > 4 && !f[3].is_empty() && !f[4].is_empty() {
            item.xs = match parse_numbers(&f[3]) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("english-harness: {e}");
                    return 1;
                }
            };
            item.ys = match parse_numbers(&f[4]) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("english-harness: {e}");
                    return 1;
                }
            };
        }

        let mut sn = SessionNote::default();
        if session_mode {
            sn = parse_session_note(&item.note);
            if !sn.session_id.is_empty() && sn.session_id != prev_session {
                stack.forget();
                prev_session = sn.session_id.clone();
                session_failed = false;
            }
            if session_failed
                && matches!(
                    sn.action.as_str(),
                    "verify_turn" | "verify_entity" | "forget" | "turn_commit" | "probe_cold"
                )
            {
                let _ = writeln!(
                    out,
                    "{}\t{}\t__SETUP_FAIL__\t\t0\t0",
                    item.typed, item.target
                );
                continue;
            }
            if sn.action == "forget" {
                stack.forget();
                if item.typed.is_empty() {
                    let _ = writeln!(out, "{}\t{}\t\t\t0\t0", item.typed, item.target);
                    continue;
                }
            }
            if sn.action == "turn_commit" {
                let start = Instant::now();
                let result = match stack.commit_turn(&item, sn.send) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("english-harness: {e}");
                        return 1;
                    }
                };
                let us = start.elapsed().as_micros() as u64;
                let expected = if item.target.is_empty() {
                    &item.typed
                } else {
                    &item.target
                };
                if result.committed != *expected {
                    eprintln!(
                        "english-harness: turn_commit mismatch in s={} wanted=\"{}\" got=\"{}\"",
                        sn.session_id, expected, result.committed
                    );
                    session_failed = true;
                    setup_failures += 1;
                    stack.forget();
                }
                let top3 = result
                    .strip
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(",");
                let _ = writeln!(
                    out,
                    "{}\t{}\t{}\t{}\t{}\t0",
                    item.typed, item.target, result.committed, top3, us
                );
                continue;
            }
        }

        let mut micros: Vec<u64> = Vec::new();
        let mut result = Output::default();
        let mut shown_after = 0usize;
        if !item.typed.is_empty() {
            if let Err(e) = stack.begin(&item) {
                eprintln!("english-harness: {e}");
                return 1;
            }
        }
        let steps: Vec<(usize, usize)> = if item.typed.is_empty() {
            vec![(0, 0)]
        } else {
            item.typed
                .char_indices()
                .enumerate()
                .map(|(char_idx, (byte_idx, ch))| (char_idx + 1, byte_idx + ch.len_utf8()))
                .collect()
        };
        for (n_chars, end_byte) in steps {
            let prefix = Item {
                context: item.context.clone(),
                typed: item.typed[..end_byte].to_owned(),
                target: item.target.clone(),
                xs: if item.xs.len() >= n_chars {
                    item.xs[..n_chars].to_vec()
                } else {
                    Vec::new()
                },
                ys: if item.ys.len() >= n_chars {
                    item.ys[..n_chars].to_vec()
                } else {
                    Vec::new()
                },
                note: item.note.clone(),
            };
            let start = Instant::now();
            result = match stack.run(&prefix) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("english-harness: {e}");
                    return 1;
                }
            };
            micros.push(start.elapsed().as_micros() as u64);
            let top_len = result.strip.len().min(3);
            if shown_after == 0
                && n_chars > 0
                && result.strip[..top_len].iter().any(|s| s == &item.target)
            {
                shown_after = n_chars;
            }
        }
        if session_mode {
            stack.end_verify();
            if sn.action == "probe_cold" {
                stack.forget();
            }
        }

        let top3 = result
            .strip
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        let times = micros
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}",
            item.typed, item.target, result.committed, top3, times, shown_after
        );
    }

    if setup_failures > 0 {
        eprintln!("english-harness: ERROR: {setup_failures} turn_commit setup failure(s)");
    }
    let _ = out.flush();
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::{Arc, Mutex};

    type RecordedRun = (String, Vec<i32>, Vec<i32>);

    struct RecordingStack {
        seen: Arc<Mutex<Vec<RecordedRun>>>,
    }

    impl EnglishStack for RecordingStack {
        fn run(&mut self, item: &Item) -> Result<Output, String> {
            self.seen
                .lock()
                .unwrap()
                .push((item.typed.clone(), item.xs.clone(), item.ys.clone()));
            let strip = if item.typed == "caf" || item.typed == "café" {
                vec!["café".to_owned()]
            } else {
                vec![]
            };
            Ok(Output {
                strip,
                committed: item.typed.clone(),
            })
        }
    }

    #[test]
    fn run_english_harness_handles_multibyte_utf8() {
        let dir = std::env::temp_dir().join(format!("sebtype-bench-utf8-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let in_path = dir.join("in.tsv");
        let out_path = dir.join("out.tsv");
        fs::write(&in_path, "\tcafé\tcafé\t10,20,30,40\t50,60,70,80\n").unwrap();

        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        let args = vec![
            "english-test".to_owned(),
            in_path.to_string_lossy().into_owned(),
            out_path.to_string_lossy().into_owned(),
            "stub".to_owned(),
        ];
        let rc = run_english_harness(&args, |_| Ok(Box::new(RecordingStack { seen: seen_clone })));
        assert_eq!(rc, 0);

        let recorded = seen.lock().unwrap();
        let prefixes: Vec<&str> = recorded.iter().map(|(t, _, _)| t.as_str()).collect();
        assert_eq!(prefixes, vec!["c", "ca", "caf", "café"]);
        assert_eq!(recorded[3].1, vec![10, 20, 30, 40]);
        assert_eq!(recorded[3].2, vec![50, 60, 70, 80]);

        let out_str = fs::read_to_string(&out_path).unwrap();
        let cols: Vec<&str> = out_str.trim_end().split('\t').collect();
        assert_eq!(cols[0], "café");
        assert_eq!(cols[1], "café");
        assert_eq!(cols[2], "café");
        assert_eq!(cols[3], "café");
        assert_eq!(cols[5], "3");

        let _ = fs::remove_dir_all(&dir);
    }
}
