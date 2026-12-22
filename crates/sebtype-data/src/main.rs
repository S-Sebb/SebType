use std::process::ExitCode;

fn usage() -> &'static str {
    "SebType deterministic data & dictionary builders (#870)\n\
     \n\
     Usage:\n\
       sebtype-data emoji OUTPUT EMOJI_TEST ANN_EN DERIVED_EN ANN_ZH DERIVED_ZH ANN_JA DERIVED_JA ASCII\n\
       sebtype-data v202 <roundtrip|stats|dump-json> DICT_PATH\n\
       sebtype-data en-dict [--offensive FILE] BASE WORDFREQ_MSGPACK_GZ SCOWL_HUNSPELL_DIR OUT_DICT OUT_COMBINED_GZ\n\
       sebtype-data en-bench CHAT_PROMPTS_JSONL_GZ MISSPELLINGS_TXT DICT...\n\
       sebtype-data wubi [--out DIR] [--cache DIR] [--offline]\n\
       sebtype-data japanese [--out DIR] [--cache DIR] --mozc-data DIR [--corpus-counts FILE] [--max-entries N] [--max-sudachi N] [--max-bigrams N] [--offline]\n\
       sebtype-data chinese [dump-opencc-t2s|dump-static-lexicon] [--out DIR] [--cache DIR] [--corpus-counts FILE] [--extract-record FILE] [--max-words N] [--max-bigrams N] [--offline]"
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }
    let res = match args[0].as_str() {
        "emoji" => sebtype_data::emoji::run_cli(&args[1..]),
        "v202" => sebtype_data::v202::run_cli(&args[1..]),
        "en-dict" => sebtype_data::en_dict::run_cli(&args[1..]),
        "en-bench" => sebtype_data::en_dict::run_bench_cli(&args[1..]),
        "wubi" => sebtype_data::wubi::run_cli(&args[1..]),
        "japanese" => sebtype_data::japanese::run_cli(&args[1..]),
        "chinese" => sebtype_data::chinese::run_cli(&args[1..]),
        other => Err(format!("unknown subcommand {other:?}\n\n{}", usage())),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("sebtype-data: {msg}");
            ExitCode::FAILURE
        }
    }
}
