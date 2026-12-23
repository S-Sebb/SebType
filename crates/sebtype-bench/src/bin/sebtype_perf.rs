//! Unified CLI for Android Perfetto / performance summary & reference tools
//! (ports `android/perf/{opens,textdiff,reference,table}.py` and `tools/perf_reference.py`).

use std::env;
use std::path::Path;
use std::process::ExitCode;

use sebtype_bench::perf_tools;

fn usage() -> ! {
    eprintln!(
        "usage:\n  sebtype-perf opens first|warm|cold OPENS.csv\n  sebtype-perf textdiff TAPPED FIELD_FILE [FILLER_CHARS]\n  sebtype-perf reference settings|stale|write|compare FILE ...\n  sebtype-perf table WORK_DIR RESULTS_FILE"
    );
    std::process::exit(2);
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "opens" => {
            if args.len() < 3 {
                usage();
            }
            match perf_tools::run_opens(&args[1], Path::new(&args[2])) {
                Ok(out) => {
                    print!("{}", out);
                    ExitCode::SUCCESS
                }
                Err(msg) => {
                    eprintln!("{}", msg);
                    ExitCode::from(1)
                }
            }
        }
        "textdiff" => {
            if args.len() < 3 {
                usage();
            }
            let filler_chars: usize = args
                .get(3)
                .map(|s| {
                    s.parse::<usize>().unwrap_or_else(|e| {
                        eprintln!("invalid FILLER_CHARS {s:?}: {e}");
                        std::process::exit(2);
                    })
                })
                .unwrap_or(0);
            match perf_tools::run_textdiff(&args[1], Path::new(&args[2]), filler_chars) {
                Ok((out, code)) => {
                    print!("{}", out);
                    ExitCode::from(code as u8)
                }
                Err(msg) => {
                    eprintln!("{}", msg);
                    ExitCode::from(1)
                }
            }
        }
        "reference" => match perf_tools::run_reference(&args[1..]) {
            Ok(out) => {
                print!("{}", out);
                ExitCode::SUCCESS
            }
            Err(msg) => {
                eprintln!("{}", msg);
                ExitCode::from(1)
            }
        },
        "table" => {
            if args.len() < 3 {
                usage();
            }
            match perf_tools::run_table(Path::new(&args[1]), Path::new(&args[2])) {
                Ok(out) => {
                    print!("{}", out);
                    ExitCode::SUCCESS
                }
                Err(msg) => {
                    eprintln!("{}", msg);
                    ExitCode::from(1)
                }
            }
        }
        _ => usage(),
    }
}
