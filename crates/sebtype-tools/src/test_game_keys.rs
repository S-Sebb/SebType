//! `test-game-keys.sh`'s checks, inside its nested KWin (#665, #789).
//!
//! Port of `pc/linux/test-game-keys.py` to Rust.

use std::env;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use zbus::blocking::Connection;

use crate::private_sebtype::{
    control_debug_info, control_state, ibus_create_context, ibus_focus_in, ibus_focus_out,
    ibus_process_key_event, ibus_set_capabilities, IBUS_RELEASE_MASK, IBUS_SUPER_MASK,
};

fn wait_until<F: FnMut() -> bool>(mut cond: F, secs: f64) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn xdotool(args: &[&str]) -> String {
    Command::new("xdotool")
        .args(args)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

pub fn run(args: &[String]) -> i32 {
    if args.is_empty() || args.len() > 2 {
        eprintln!("Usage: sebtype-tools test-game-keys <out> [sdl-game-bin]");
        return 2;
    }
    let out = &args[0];

    let result = |name: &str, ok: bool, why: &str| -> bool {
        let line = format!("{} {name}: {why}", if ok { "PASS" } else { "FAIL" });
        println!("{line}");
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{out}/results.txt"))
        {
            let _ = writeln!(f, "{line}");
        }
        ok
    };

    let conn = match Connection::session() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("test-game-keys: session D-Bus: {e}");
            return 1;
        }
    };

    let lang = || -> String {
        control_state(&conn)
            .map(|(l, _, _, _)| l)
            .unwrap_or_default()
    };

    let up = || -> bool {
        control_debug_info(&conn)
            .map(|dbg| dbg.contains("xim_server=active"))
            .unwrap_or(false)
    };

    if !wait_until(up, 20.0) {
        result("sebtype-up", false, "sebtype-im never came on the bus/XIM");
        return 1;
    }

    let browser = match ibus_create_context(&conn, "firefox") {
        Ok(p) => p.to_string(),
        Err(e) => {
            eprintln!("test-game-keys: CreateInputContext: {e}");
            return 1;
        }
    };
    let _ = ibus_set_capabilities(&conn, &browser, (1 << 0) | (1 << 3));
    let _ = ibus_focus_in(&conn, &browser);

    let key = |sym: u32, state: u32, release: bool| {
        let _ = ibus_process_key_event(
            &conn,
            &browser,
            sym,
            0,
            state | if release { IBUS_RELEASE_MASK } else { 0 },
        );
    };

    key(0xFFEB, 0, false);
    key(0x20, IBUS_SUPER_MASK, false);
    key(0x20, IBUS_SUPER_MASK, true);
    key(0xFFEB, IBUS_SUPER_MASK, true);

    let zh_ready = || -> bool {
        control_state(&conn)
            .map(|(_, _, _, icon)| icon == "sebtype-zh")
            .unwrap_or(false)
    };

    if !(lang() == "zh" && wait_until(zh_ready, 30.0)) {
        let icon = control_state(&conn).map(|s| s.3).unwrap_or_default();
        result(
            "browser-in-chinese",
            false,
            &format!("the browser is in {:?}, the icon {:?}", lang(), icon),
        );
        return 1;
    }

    let _ = ibus_focus_out(&conn, &browser);

    let log_file = match File::create(format!("{out}/sdl-game.log")) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("test-game-keys: create sdl-game.log: {e}");
            return 1;
        }
    };
    let self_exe = env::current_exe().unwrap_or_else(|_| Path::new("sebtype-tools").to_path_buf());
    let mut game = match Command::new(&self_exe)
        .args(["sdl-game", "60"])
        .env("SDL_VIDEODRIVER", "x11")
        .env("XMODIFIERS", "@im=sebtype")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log_file))
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("test-game-keys: spawn sdl-game: {e}");
            return 1;
        }
    };

    let (tx, rx) = mpsc::channel::<String>();
    if let Some(stdout) = game.stdout.take() {
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l.trim().to_string()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
    }

    let mut lines: Vec<String> = Vec::new();
    let read_for = |secs: f64, lines: &mut Vec<String>| {
        let end = Instant::now() + Duration::from_secs_f64(secs);
        loop {
            let Some(rem) = end.checked_duration_since(Instant::now()) else {
                break;
            };
            match rx.recv_timeout(rem.min(Duration::from_millis(50))) {
                Ok(l) => lines.push(l),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    };

    read_for(5.0, &mut lines);
    let win_out = xdotool(&["search", "--name", "SebType game"]);
    if let Some(win) = win_out.split_whitespace().next() {
        let _ = xdotool(&["windowfocus", win]);
    }
    read_for(3.0, &mut lines);
    if !lines.iter().any(|l| l == "ready") {
        let _ = game.kill();
        let _ = game.wait();
        result(
            "game-has-focus",
            false,
            &format!("the game never got the keyboard focus: {lines:?}"),
        );
        return 1;
    }

    let mut typed = |keys: &[&str]| -> Vec<String> {
        lines.clear();
        for &k in keys {
            let _ = xdotool(&["key", "--delay", "100", k]);
        }
        read_for(2.0, &mut lines);
        lines
            .iter()
            .filter(|l| l.starts_with("text") || l.starts_with("editing"))
            .cloned()
            .collect()
    };

    let contexts = || -> String {
        control_debug_info(&conn)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" | ")
    };

    let got = typed(&["w", "a", "s", "d", "h", "g", "f"]);
    let want: Vec<String> = "wasdhgf".chars().map(|c| format!("text {c}")).collect();
    let mut ok = result(
        "game-keys-reach-the-game",
        got == want,
        &if got == want {
            "W A S D H G F as typed, no preedit".to_string()
        } else {
            format!("{got:?}, the game in {:?}; {}", lang(), contexts())
        },
    );

    let was = lang();
    let _ = typed(&["super+space"]);
    let switched = lang();
    let got = typed(&["w", "a"]);
    ok &= result(
        "game-keys-reach-sebtype",
        switched == "zh" && !got.iter().any(|l| l.starts_with("text")),
        &format!(
            "the game was in {was:?}, Win+Space there {switched:?}, then w a gave {got:?}"
        ),
    );

    let _ = typed(&["super+space"]);
    drop(game.stdin.take());
    let wait_end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < wait_end {
        if let Ok(Some(_)) = game.try_wait() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = game.kill();
    let _ = game.wait();

    let _ = ibus_focus_in(&conn, &browser);
    thread::sleep(Duration::from_millis(200));
    ok &= result(
        "browser-keeps-chinese",
        lang() == "zh",
        &format!("the browser is in {:?} after the game", lang()),
    );

    if ok { 0 } else { 1 }
}
