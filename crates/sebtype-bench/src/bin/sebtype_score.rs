//! Unified CLI for SebType's offline evaluation scorers and Chinese harness helpers:
//! - `zh-score` (`android/test/chinese-lm/score.py`)
//! - `zh-check-sets` (`android/test/chinese-lm/check_sets.py`)
//! - `zh-make-slips` (`android/test/chinese-lm/make_slips.py`)
//! - `zh-tune-fix` (`android/test/chinese-lm/tune_fix.py`)
//! - `ja-score` (`android/test/japanese-lm/score.py`)
//! - `en-score` (`android/test/english/score.py`)

use std::env;
use std::path::Path;
use std::process::ExitCode;

use sebtype_bench::{en_score, ja_score, zh_score, zh_tools};

fn usage() -> ! {
    eprintln!(
        "usage:\n  sebtype-score zh-score [OUT_DIR [SETS_DIR] | --compare A B | --table A B | --profile DIR | --bar [--baseline BASE] SUMMARY [STACK [BASE]]]\n  sebtype-score zh-check-sets [DEV_DIR]\n  sebtype-score zh-audit-sets [DEV_DIR]\n  sebtype-score zh-make-slips SETS_DIR [HARNESS_SETS_DIR] | --dev DEV_DIR\n  sebtype-score zh-tune-fix OUT_DIR SETS_DIR [MARGIN FLOOR]\n  sebtype-score ja-score [OUT_DIR [SETS_DIR] | --compare A B | --table A B | --bar [--baseline BASE] SUMMARY [CAND [BASE]]]\n  sebtype-score en-score [RUN_DIR | --compare S1 S2 | --table S1 S2 [T] | --bar S T]"
    );
    std::process::exit(2);
}

fn die(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("{}", msg);
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    let sub = args[0].as_str();
    let rest = &args[1..];

    match sub {
        "zh-score" => {
            if rest.is_empty() {
                usage();
            }
            match rest[0].as_str() {
                "--compare" => {
                    if rest.len() < 3 {
                        usage();
                    }
                    match zh_score::compare(Path::new(&rest[1]), Path::new(&rest[2])) {
                        Ok((out, code)) => {
                            print!("{}", out);
                            ExitCode::from(code as u8)
                        }
                        Err(e) => die(e),
                    }
                }
                "--table" => {
                    if rest.len() < 3 {
                        usage();
                    }
                    match zh_score::table(Path::new(&rest[1]), Path::new(&rest[2])) {
                        Ok(out) => {
                            print!("{}", out);
                            ExitCode::SUCCESS
                        }
                        Err(e) => die(e),
                    }
                }
                "--profile" => {
                    if rest.len() < 2 {
                        usage();
                    }
                    match zh_score::profile(Path::new(&rest[1])) {
                        Ok(out) => {
                            print!("{}", out);
                            ExitCode::SUCCESS
                        }
                        Err(e) => die(e),
                    }
                }
                "--bar" => {
                    let mut baseline: Option<&str> = None;
                    let mut pos: Vec<&str> = Vec::new();
                    let mut i = 1;
                    while i < rest.len() {
                        if rest[i] == "--baseline" {
                            if i + 1 >= rest.len() {
                                return die("zh-score --bar: --baseline requires a path");
                            }
                            baseline = Some(&rest[i + 1]);
                            i += 2;
                        } else if let Some(v) = rest[i].strip_prefix("--baseline=") {
                            baseline = Some(v);
                            i += 1;
                        } else {
                            pos.push(&rest[i]);
                            i += 1;
                        }
                    }
                    if pos.is_empty() {
                        return die("zh-score --bar: SUMMARY path required");
                    }
                    match zh_score::bar(
                        Path::new(pos[0]),
                        pos.get(1).copied(),
                        pos.get(2).copied(),
                        baseline.map(Path::new),
                    ) {
                        Ok((out, ok)) => {
                            print!("{}", out);
                            if ok {
                                ExitCode::SUCCESS
                            } else {
                                ExitCode::from(1)
                            }
                        }
                        Err(e) => die(e),
                    }
                }
                _ => {
                    let out_dir = Path::new(&rest[0]);
                    let sets = rest.get(1).map(|s| Path::new(s.as_str()));
                    match zh_score::summarise(out_dir, sets) {
                        Ok(json) => {
                            println!("{}", json.to_python_json(false, false));
                            ExitCode::SUCCESS
                        }
                        Err(e) => die(e),
                    }
                }
            }
        }

        "zh-check-sets" => {
            let dev = rest.first().map(|s| Path::new(s.as_str()));
            match zh_tools::run_check_sets(dev) {
                Ok((out, code)) => {
                    print!("{}", out);
                    ExitCode::from(code as u8)
                }
                Err(e) => die(e),
            }
        }

        "zh-audit-sets" => {
            let dev = rest.first().map(|s| Path::new(s.as_str()));
            match zh_tools::run_audit_sets(dev) {
                Ok((out, code)) => {
                    print!("{}", out);
                    ExitCode::from(code as u8)
                }
                Err(e) => die(e),
            }
        }

        "zh-make-slips" => match zh_tools::run_make_slips(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => die(e),
        },

        "zh-tune-fix" => match zh_tools::run_tune_fix(rest) {
            Ok(out) => {
                print!("{}", out);
                ExitCode::SUCCESS
            }
            Err(e) => die(e),
        },

        "ja-score" => {
            if rest.is_empty() {
                usage();
            }
            match rest[0].as_str() {
                "--compare" => {
                    if rest.len() < 3 {
                        usage();
                    }
                    match ja_score::compare(Path::new(&rest[1]), Path::new(&rest[2])) {
                        Ok((out, code)) => {
                            print!("{}", out);
                            ExitCode::from(code as u8)
                        }
                        Err(e) => die(e),
                    }
                }
                "--table" => {
                    if rest.len() < 3 {
                        usage();
                    }
                    match ja_score::table(Path::new(&rest[1]), Path::new(&rest[2])) {
                        Ok(out) => {
                            print!("{}", out);
                            ExitCode::SUCCESS
                        }
                        Err(e) => die(e),
                    }
                }
                "--bar" => {
                    let mut baseline: Option<&str> = None;
                    let mut pos: Vec<&str> = Vec::new();
                    let mut i = 1;
                    while i < rest.len() {
                        if rest[i] == "--baseline" {
                            if i + 1 >= rest.len() {
                                return die("ja-score --bar: --baseline requires a path");
                            }
                            baseline = Some(&rest[i + 1]);
                            i += 2;
                        } else if let Some(v) = rest[i].strip_prefix("--baseline=") {
                            baseline = Some(v);
                            i += 1;
                        } else {
                            pos.push(&rest[i]);
                            i += 1;
                        }
                    }
                    if pos.is_empty() {
                        return die("ja-score --bar: SUMMARY path required");
                    }
                    match ja_score::bar(
                        Path::new(pos[0]),
                        pos.get(1).copied(),
                        pos.get(2).copied(),
                        baseline.map(Path::new),
                    ) {
                        Ok((out, ok)) => {
                            print!("{}", out);
                            if ok {
                                ExitCode::SUCCESS
                            } else {
                                ExitCode::from(1)
                            }
                        }
                        Err(e) => die(e),
                    }
                }
                _ => {
                    let out_dir = Path::new(&rest[0]);
                    let sets = rest.get(1).map(|s| Path::new(s.as_str()));
                    match ja_score::summarise(out_dir, sets) {
                        Ok(json) => {
                            println!("{}", json.to_python_json(false, false));
                            ExitCode::SUCCESS
                        }
                        Err(e) => die(e),
                    }
                }
            }
        }

        "en-score" => {
            if rest.is_empty() {
                usage();
            }
            match rest[0].as_str() {
                "--compare" => {
                    if rest.len() < 3 {
                        usage();
                    }
                    match en_score::compare(Path::new(&rest[1]), Path::new(&rest[2])) {
                        Ok((out, ok)) => {
                            print!("{}", out);
                            if ok {
                                ExitCode::SUCCESS
                            } else {
                                ExitCode::from(1)
                            }
                        }
                        Err(e) => die(e),
                    }
                }
                "--table" => {
                    if rest.len() < 3 {
                        usage();
                    }
                    let today = rest.get(3).map(|s| Path::new(s.as_str()));
                    match en_score::table(Path::new(&rest[1]), Path::new(&rest[2]), today) {
                        Ok(out) => {
                            print!("{}", out);
                            ExitCode::SUCCESS
                        }
                        Err(e) => die(e),
                    }
                }
                "--bar" => {
                    if rest.len() < 3 {
                        usage();
                    }
                    match en_score::bar(Path::new(&rest[1]), Path::new(&rest[2])) {
                        Ok((out, ok)) => {
                            print!("{}", out);
                            if ok {
                                ExitCode::SUCCESS
                            } else {
                                ExitCode::from(1)
                            }
                        }
                        Err(e) => die(e),
                    }
                }
                _ => match en_score::summarise(Path::new(&rest[0])) {
                    Ok(json) => {
                        println!("{}", json.to_python_json(true, true));
                        ExitCode::SUCCESS
                    }
                    Err(e) => die(e),
                },
            }
        }

        _ => usage(),
    }
}
