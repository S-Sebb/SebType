//! Forget learned words while standalone `sebtype-im` runs (#375, #789).

use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use zbus::blocking::Connection;

use crate::private_sebtype::{
    control_forget, control_save, ibus_create_context, ibus_focus_in, ibus_process_key_event,
    SebTypeDaemon, DEFAULT_CAP, IBUS_RELEASE_MASK,
};

fn other_app() -> i32 {
    let conn = match Connection::session() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("other-app: session D-Bus: {e}");
            return 1;
        }
    };
    let path = match ibus_create_context(&conn, "other-app") {
        Ok(p) => p.to_string(),
        Err(e) => {
            eprintln!("other-app: CreateInputContext: {e}");
            return 1;
        }
    };
    if let Err(e) = ibus_focus_in(&conn, &path) {
        eprintln!("other-app: FocusIn: {e}");
        return 1;
    }
    loop {
        for sym in ['k' as u32, 'a' as u32, 0xFF1B] {
            if ibus_process_key_event(&conn, &path, sym, 0, 0).is_err() {
                return 0;
            }
            if ibus_process_key_event(&conn, &path, sym, 0, IBUS_RELEASE_MASK).is_err() {
                return 0;
            }
        }
    }
}

struct ChmodRestoreGuard(Vec<String>);

impl Drop for ChmodRestoreGuard {
    fn drop(&mut self) {
        for dir in &self.0 {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
        }
    }
}

fn read_text(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

pub fn run(args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!("Usage: sebtype-tools test-forget <out> <configurator-tests-exe> [configurator]");
        return 2;
    }
    let out = &args[0];
    let tests = &args[1];
    if tests == "--other-app" {
        return other_app();
    }
    let app = args.get(2).map(|s| s.as_str()).unwrap_or("");

    let mut failed = 0usize;
    let mut result = |name: &str, ok: bool, why: &str| {
        if !ok {
            failed += 1;
        }
        let line = format!("{} {name}: {why}", if ok { "PASS" } else { "FAIL" });
        println!("{line}");
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{out}/forget-results.txt"))
        {
            let _ = writeln!(f, "{line}");
        }
    };

    let xdg_data = match env::var("XDG_DATA_HOME") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("test-forget: XDG_DATA_HOME not set");
            return 1;
        }
    };

    let words: [(&str, &str, &str); 2] = [
        ("zh", "shishi ", "shishi4"),
        ("ja", "kisha \n", "kisha    \n"),
    ];
    let predict = "kisi\t\n";

    let zh_dir = format!("{xdg_data}/sebtype/chinese");
    let ja_dir = format!("{xdg_data}/sebtype/japanese");
    let snapshot = "# Rime user dictionary\n#@/db_name\trime_ice\n";
    let phone_snap = format!("{zh_dir}/sync/phone/rime_ice.userdb.txt");
    let my_words = format!("{zh_dir}/zh_my_words.tsv");
    let synced_my_words = format!("{zh_dir}/sync/phone/zh_my_words.userdb.txt");
    let ja_my_words = format!("{ja_dir}/ja_my_words.tsv");

    if let Err(e) = fs::create_dir_all(Path::new(&phone_snap).parent().unwrap())
        .and_then(|()| fs::create_dir_all(&ja_dir))
        .and_then(|()| fs::write(&phone_snap, snapshot))
        .and_then(|()| fs::write(&my_words, "测词\tceci\n"))
        .and_then(|()| fs::write(&synced_my_words, "ceci\t测词\t名詞\t\t1000\n"))
        .and_then(|()| fs::write(&ja_my_words, "せぶ\tSebType\t1\n"))
    {
        eprintln!("test-forget: setup fixtures: {e}");
        return 1;
    }

    let sync_daemon = |d: &SebTypeDaemon| -> bool {
        if control_save(&d.conn).is_err() {
            return false;
        }
        let wals = [
            format!("{zh_dir}/zh_learned.wal"),
            format!("{ja_dir}/ja_learned.wal"),
        ];
        for _ in 0..80 {
            if !wals.iter().any(|w| Path::new(w).exists()) {
                return true;
            }
            thread::sleep(Duration::from_millis(100));
        }
        !wals.iter().any(|w| Path::new(w).exists())
    };

    let mut d = match SebTypeDaemon::start(
        Path::new(&format!("{out}/forget-sebtype-first.log")),
        true,
        DEFAULT_CAP,
    ) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("test-forget: {e}");
            return 1;
        }
    };

    let mut first = std::collections::BTreeMap::<&str, String>::new();
    let mut picked = std::collections::BTreeMap::<&str, String>::new();
    let mut predicted = String::new();
    for &(lang, top, fourth) in &words {
        let ready = d.language(lang).unwrap_or(false);
        if lang == "ja" {
            predicted = d.type_keys(predict).unwrap_or_default();
        }
        let f_txt = d.type_keys(top).unwrap_or_default();
        let p_txt = d.type_keys(fourth).unwrap_or_default();
        let again = d.type_keys(top).unwrap_or_default();
        let ok =
            ready && !f_txt.is_empty() && !p_txt.is_empty() && p_txt != f_txt && again == p_txt;
        result(
            &format!("{lang}-learns"),
            ok,
            &format!(
                "{}, first '{f_txt}', 4th '{p_txt}', then first '{again}'",
                if ready { "ready" } else { "never ready" }
            ),
        );
        first.insert(lang, f_txt);
        picked.insert(lang, p_txt);
    }

    let now = d.type_keys(predict).unwrap_or_default();
    result(
        "ja-learns-prediction",
        predicted != picked["ja"] && now == picked["ja"],
        &format!(
            "きし predicted '{predicted}', after '{}' '{now}'",
            picked["ja"]
        ),
    );

    let synced = sync_daemon(&d);
    let zh_tsv_exists = Path::new(&format!("{zh_dir}/zh_learned.tsv")).exists();
    let ja_tsv_exists = Path::new(&format!("{ja_dir}/ja_learned.tsv")).exists();
    result(
        "zh-flushes-learned-tsv",
        synced && zh_tsv_exists,
        &format!(
            "zh_learned.tsv {} in {zh_dir}",
            if zh_tsv_exists { "present" } else { "missing" }
        ),
    );
    result(
        "ja-flushes-learned-tsv",
        synced && ja_tsv_exists,
        &format!(
            "ja_learned.tsv {} in {ja_dir}",
            if ja_tsv_exists { "present" } else { "missing" }
        ),
    );

    let mut exits = std::collections::BTreeMap::<String, i32>::new();
    for extra in [&[][..], &["en"][..], &["JA"][..]] {
        let rc = Command::new(app)
            .arg("--forget")
            .args(extra)
            .output()
            .ok()
            .and_then(|o| o.status.code())
            .unwrap_or(-1);
        exits.insert(extra.join(" "), rc);
    }
    let mut kept = std::collections::BTreeMap::<&str, String>::new();
    for &(lang, top, _) in &words {
        let val = if d.language(lang).unwrap_or(false) {
            d.type_keys(top).unwrap_or_default()
        } else {
            String::new()
        };
        kept.insert(lang, val);
    }
    result(
        "configurator-forget-refuses-other-languages",
        exits.values().all(|&rc| rc != 0) && kept == picked,
        &format!("--forget exits {exits:?}, then first {kept:?}, want {picked:?}"),
    );

    let mut answers = std::collections::BTreeMap::<&str, String>::new();
    for lang in ["en", "xx", ""] {
        let ans = match control_forget(&d.conn, lang) {
            Ok(s) => s,
            Err(e) => format!("no answer ({e})"),
        };
        answers.insert(lang, ans);
    }
    let alive = d.is_alive();
    result(
        "dbus-forget-refuses-other-languages",
        alive
            && answers
                .values()
                .all(|a| !a.is_empty() && !a.starts_with("no answer")),
        &format!(
            "{}, answers {answers:?}",
            if alive {
                "sebtype-im runs".to_string()
            } else {
                "sebtype-im exited".to_string()
            }
        ),
    );

    let own = format!("{ja_dir}/ja_learned.tsv");
    let record = || -> String {
        format!(
            "{}{}",
            read_text(&own),
            read_text(&format!("{ja_dir}/ja_learned.wal"))
        )
    };
    let recorded = record().contains(&format!("\t{}\t", picked["ja"]));

    let self_exe = match env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("test-forget: failed to resolve current executable: {e}");
            d.stop();
            return 1;
        }
    };
    let mut typer = match Command::new(&self_exe)
        .args(["test-forget", out, "--other-app"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            eprintln!(
                "test-forget: failed to spawn --other-app helper ({}): {e}",
                self_exe.display()
            );
            d.stop();
            return 1;
        }
    };
    thread::sleep(Duration::from_secs(1));

    let forgot = Command::new(tests)
        .args([
            "--ignored",
            "--exact",
            "linux::tests::private_sebtype_forgets",
        ])
        .output();
    let _ = typer.kill();
    let _ = typer.wait();
    let _ = d.focus();

    let (forgot_rc, forgot_log) = match forgot {
        Ok(o) => {
            let mut txt = String::from_utf8_lossy(&o.stdout).into_owned();
            txt.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.code().unwrap_or(-1), txt)
        }
        Err(e) => (-1, format!("spawn failed: {e}")),
    };
    let _ = fs::write(format!("{out}/forget-configurator.log"), &forgot_log);
    result(
        "configurator-forgets",
        forgot_rc == 0,
        &format!("exit {forgot_rc}, see {out}/forget-configurator.log"),
    );

    let rec_after = record();
    result(
        "ja-record-forgotten",
        recorded
            && !Path::new(&own).exists()
            && !Path::new(&format!("{ja_dir}/ja_learned.wal")).exists()
            && Path::new(&format!("{ja_dir}/ja_learned.forgotten")).exists()
            && Path::new(&ja_my_words).exists(),
        &format!(
            "'{}' {} the record before, after {rec_after:?}",
            picked["ja"],
            if recorded { "in" } else { "not in" }
        ),
    );
    result(
        "zh-snapshots-forgotten-and-my-words-kept",
        !Path::new(&phone_snap).exists()
            && Path::new(&my_words).exists()
            && Path::new(&synced_my_words).exists(),
        &format!(
            "phone_snap exists={}, my_words exists={}",
            Path::new(&phone_snap).exists(),
            Path::new(&my_words).exists()
        ),
    );

    for &(lang, top, _) in &words {
        let ready = d.language(lang).unwrap_or(false);
        let now = d.type_keys(top).unwrap_or_default();
        result(
            &format!("{lang}-forgotten-while-typing"),
            ready && now == first[lang],
            &format!("first '{now}', want '{}'", first[lang]),
        );
    }
    let now = d.type_keys(predict).unwrap_or_default();
    result(
        "ja-prediction-forgotten-while-typing",
        !now.is_empty() && now != picked["ja"],
        &format!("きし predicted '{now}', not '{}'", picked["ja"]),
    );

    let synced = sync_daemon(&d);
    let zh_now = if d.language("zh").unwrap_or(false) {
        d.type_keys(words[0].1).unwrap_or_default()
    } else {
        String::new()
    };
    result(
        "zh-forgotten-after-sync",
        synced && zh_now == first["zh"],
        &format!(
            "{}, first '{zh_now}', want '{}'",
            if synced { "synced" } else { "no sync" },
            first["zh"]
        ),
    );
    d.stop();

    let mut d = match SebTypeDaemon::start(
        Path::new(&format!("{out}/forget-sebtype-restarted.log")),
        true,
        DEFAULT_CAP,
    ) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("test-forget restart: {e}");
            return 1;
        }
    };
    for &(lang, top, _) in &words {
        let ready = d.language(lang).unwrap_or(false);
        let now = d.type_keys(top).unwrap_or_default();
        result(
            &format!("{lang}-forgotten-after-restart"),
            ready && now == first[lang],
            &format!("first '{now}', want '{}'", first[lang]),
        );
    }
    let now = d.type_keys(predict).unwrap_or_default();
    result(
        "ja-prediction-forgotten-after-restart",
        !now.is_empty() && now != picked["ja"],
        &format!("きし predicted '{now}', not '{}'", picked["ja"]),
    );

    let dirs = vec![zh_dir.clone(), ja_dir.clone()];
    for (folder, name) in dirs.iter().zip(["zh_learned.tsv", "ja_learned.tsv"]) {
        let _ = fs::create_dir_all(folder);
        let _ = fs::write(format!("{folder}/{name}"), "made up\n");
        let _ = fs::set_permissions(folder, fs::Permissions::from_mode(0o555));
    }
    let (perm_rc, perm_stdout) = {
        let _guard = ChmodRestoreGuard(dirs);
        match Command::new(tests)
            .args([
                "--ignored",
                "--exact",
                "linux::tests::private_sebtype_forgets",
            ])
            .output()
        {
            Ok(o) => (
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).into_owned(),
            ),
            Err(_) => (-1, String::new()),
        }
    };
    let said = perm_stdout
        .lines()
        .find(|line| line.starts_with("Rime: "))
        .unwrap_or("");
    result(
        "configurator-says-forgetting-failed",
        perm_rc != 0 && said.matches("Permission denied").count() == 2,
        &format!(
            "exit {perm_rc}, {}",
            if said.is_empty() { "no answer" } else { said }
        ),
    );
    d.stop();

    if failed > 0 {
        1
    } else {
        0
    }
}
