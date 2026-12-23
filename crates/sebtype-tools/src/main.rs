use std::env;
use std::process::ExitCode;

fn usage() -> &'static str {
    "Usage: sebtype-tools <subcommand> [args...]

Subcommands:
  check-downloads [--self-test]
  userdb-to-futo-backup <FUTO_BACKUP> <USERDB_DIR> <OUT_BACKUP>
  compare-table stale <reference.tsv> <device> <windows> <weixin> <msime>
  compare-table <logs> <table.md> <reference.tsv> [measured <device> <windows> <weixin> <msime> <harness> <runs>]
  perf-compare <work> <runs> <perf-baseline.tsv> <reference.tsv> <machine> <commit> <model-bytes> [write]
  rdp-keys <port>
  sdl-game <seconds>
  candidate-window <OUT.png> [KEYS [LANG]]
  perf-sebtype <out> <which> <run> <zh-inputs> <ja-inputs>
  setup-wizard <texts | click NAME>
  test-forget <out> <tests> [configurator]
  test-game-keys <out> [sdl-game-cmd]
  test-learned-sync <out> <tests> <configurator>
  test-not-ready <out>
  test-update <sebtype-configurator-update-test> <sebtype-configurator>"
}

fn run() -> i32 {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        eprintln!("{}", usage());
        return 2;
    };

    match cmd.as_str() {
        "-h" | "--help" => {
            println!("{}", usage());
            0
        }
        "check-downloads" => sebtype_tools::check_downloads::run(rest),
        "userdb-to-futo-backup" => sebtype_tools::userdb_to_futo_backup::run(rest),
        "compare-table" => sebtype_tools::compare_table::run(rest),
        "perf-compare" => sebtype_tools::perf_compare::run(rest),
        "rdp-keys" => sebtype_tools::rdp_keys::run(rest),
        "sdl-game" => sebtype_tools::sdl_game::run(rest),
        #[cfg(all(target_os = "linux", feature = "linux-tools"))]
        "candidate-window" => sebtype_tools::candidate_window::run(rest),
        #[cfg(all(target_os = "linux", feature = "linux-tools"))]
        "perf-sebtype" => sebtype_tools::perf_sebtype::run(rest),
        #[cfg(all(target_os = "linux", feature = "linux-tools"))]
        "setup-wizard" => sebtype_tools::setup_wizard::run(rest),
        #[cfg(all(target_os = "linux", feature = "linux-tools"))]
        "test-forget" => sebtype_tools::test_forget::run(rest),
        #[cfg(all(target_os = "linux", feature = "linux-tools"))]
        "test-game-keys" => sebtype_tools::test_game_keys::run(rest),
        #[cfg(all(target_os = "linux", feature = "linux-tools"))]
        "test-learned-sync" => sebtype_tools::test_learned_sync::run(rest),
        #[cfg(all(target_os = "linux", feature = "linux-tools"))]
        "test-not-ready" => sebtype_tools::test_not_ready::run(rest),
        #[cfg(all(target_os = "linux", feature = "linux-tools"))]
        "test-update" => sebtype_tools::test_update::run(rest),
        #[cfg(not(all(target_os = "linux", feature = "linux-tools")))]
        "candidate-window"
        | "perf-sebtype"
        | "setup-wizard"
        | "test-forget"
        | "test-game-keys"
        | "test-learned-sync"
        | "test-not-ready"
        | "test-update" => {
            eprintln!("{cmd}: requires Linux build with `linux-tools` feature enabled");
            2
        }
        _ => {
            eprintln!("Unknown subcommand: {cmd}\n\n{}", usage());
            2
        }
    }
}

fn main() -> ExitCode {
    let code = run();
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
