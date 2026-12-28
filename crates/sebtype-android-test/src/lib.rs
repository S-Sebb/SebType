pub mod adb;
pub mod checks;
pub mod chinese;
pub mod compare_screens;
pub mod compare_settings;
pub mod image;
pub mod keyboard;
pub mod settings;
pub mod ui;
pub mod update;

#[cfg(test)]
mod tests;

use std::path::Path;

pub const USAGE: &str = "\
Usage:
  sebtype-android-test chinese <SERIAL> <APK> <BUMPED_APK> <FIELD_APK> <RESULTS> <LOGDIR> [MAIN_APK]
  sebtype-android-test settings <SERIAL> <RESULTS> <LOGDIR>
  sebtype-android-test update <DEBUG_APK> <RESULTS> <LOGDIR>
  sebtype-android-test compare-screens <TODAY_APK> <NEW_APK> <FIELD_APK> <OUTDIR>
  sebtype-android-test compare-settings <OUTDIR> <new=...> [today=...]";

pub(crate) fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Dispatches CLI subcommands and returns the process exit code (0 = ok, 1 = failure, 2 = usage error).
pub fn run_cli(args: &[String]) -> u8 {
    let Some(cmd) = args.first().map(String::as_str) else {
        eprintln!("{USAGE}");
        return 2;
    };

    if matches!(cmd, "-h" | "--help" | "help") {
        eprintln!("{USAGE}");
        return 0;
    }

    let rest = &args[1..];
    match cmd {
        "chinese" => {
            if rest.len() < 6 || rest.len() > 7 {
                eprintln!("{USAGE}");
                return 2;
            }
            let main_apk = rest.get(6).filter(|s| !s.is_empty()).map(Path::new);
            match chinese::run(
                &rest[0],
                Path::new(&rest[1]),
                Path::new(&rest[2]),
                Path::new(&rest[3]),
                Path::new(&rest[4]),
                Path::new(&rest[5]),
                main_apk,
            ) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("sebtype-android-test chinese: {e}");
                    1
                }
            }
        }
        "settings" => {
            if rest.len() != 3 {
                eprintln!("{USAGE}");
                return 2;
            }
            match settings::run(&rest[0], Path::new(&rest[1]), Path::new(&rest[2])) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("sebtype-android-test settings: {e}");
                    1
                }
            }
        }
        "update" => {
            if rest.len() != 3 {
                eprintln!("{USAGE}");
                return 2;
            }
            match update::run(
                Path::new(&rest[0]),
                Path::new(&rest[1]),
                Path::new(&rest[2]),
            ) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("sebtype-android-test update: {e}");
                    1
                }
            }
        }
        "compare-screens" => {
            if rest.len() != 4 {
                eprintln!("{USAGE}");
                return 2;
            }
            match compare_screens::run(&rest[0], &rest[1], &rest[2], Path::new(&rest[3])) {
                Ok(true) => 0,
                Ok(false) => 1,
                Err(e) => {
                    eprintln!("sebtype-android-test compare-screens: {e}");
                    1
                }
            }
        }
        "compare-settings" => {
            if rest.len() < 2 {
                eprintln!("{USAGE}");
                return 2;
            }
            let mut pairs = Vec::new();
            for kv in &rest[1..] {
                let Some((k, v)) = kv.split_once('=') else {
                    eprintln!("expected <app>=<apk>, got {kv:?}");
                    eprintln!("{USAGE}");
                    return 2;
                };
                pairs.push((k.to_string(), v.to_string()));
            }
            match compare_settings::run(Path::new(&rest[0]), &pairs) {
                Ok(true) => 0,
                Ok(false) => 1,
                Err(e) => {
                    eprintln!("sebtype-android-test compare-settings: {e}");
                    1
                }
            }
        }
        other => {
            eprintln!("unknown subcommand: {other}");
            eprintln!("{USAGE}");
            2
        }
    }
}
