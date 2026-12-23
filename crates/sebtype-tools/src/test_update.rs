//! The daily update check (#422) on Linux, in a private D-Bus session (`test.sh`'s `update-check`).
//!
//! Port of `pc/configurator/test-update.py` to Rust.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value as JsonValue};
use zbus::blocking::Connection;
use zbus::interface;
use zbus::zvariant::OwnedValue;

const NOTIFY_NAME: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";

#[derive(Debug, Clone)]
struct ShownNotification {
    app: String,
    summary: String,
    body: String,
    actions: Vec<String>,
    entry: String,
    timeout: i32,
}

#[derive(Clone)]
struct SharedNotify {
    shown: Arc<Mutex<Vec<ShownNotification>>>,
    answer: Arc<Mutex<String>>,
    conn: Arc<Mutex<Option<Connection>>>,
}

struct Notifications {
    state: SharedNotify,
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        _replaces: u32,
        _icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        timeout: i32,
    ) -> u32 {
        let entry = hints
            .get("desktop-entry")
            .and_then(|v| String::try_from(v.clone()).ok())
            .unwrap_or_default();
        let n = {
            let mut guard = self.state.shown.lock().unwrap();
            guard.push(ShownNotification {
                app: app_name.to_string(),
                summary: summary.to_string(),
                body: body.to_string(),
                actions,
                entry,
                timeout,
            });
            guard.len() as u32
        };
        let answer = self.state.answer.lock().unwrap().clone();
        let conn_opt = self.state.conn.lock().unwrap().clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            if let Some(conn) = conn_opt {
                if answer == "close" {
                    let _ = conn.emit_signal(
                        None::<&str>,
                        NOTIFY_PATH,
                        NOTIFY_NAME,
                        "NotificationClosed",
                        &(n, 2u32),
                    );
                } else {
                    let _ = conn.emit_signal(
                        None::<&str>,
                        NOTIFY_PATH,
                        NOTIFY_NAME,
                        "ActionInvoked",
                        &(n, answer.as_str()),
                    );
                }
            }
        });
        n
    }

    fn close_notification(&self, _n: u32) {}
}

struct ReleaseServer {
    port: u16,
    release: Arc<Mutex<JsonValue>>,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ReleaseServer {
    fn start() -> Result<Self, String> {
        let listener =
            TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("bind HTTP server: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("local_addr: {e}"))?
            .port();
        let release = Arc::new(Mutex::new(json!({})));
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let stop = Arc::new(AtomicBool::new(false));

        let rel_bg = Arc::clone(&release);
        let req_bg = Arc::clone(&requests);
        let stop_bg = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream else { break };
                let rel_c = Arc::clone(&rel_bg);
                let req_c = Arc::clone(&req_bg);
                thread::spawn(move || {
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_ok() {
                        let path = line
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .to_string();
                        req_c.lock().unwrap().push(path);
                        // Drain request headers
                        loop {
                            let mut h = String::new();
                            match reader.read_line(&mut h) {
                                Ok(0) | Err(_) => break,
                                Ok(_) if h == "\r\n" || h == "\n" => break,
                                Ok(_) => {}
                            }
                        }
                        let body = serde_json::to_vec(&*rel_c.lock().unwrap()).unwrap_or_default();
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
                    }
                });
            }
        });

        Ok(Self {
            port,
            release,
            requests,
            stop,
            handle: Some(handle),
        })
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn set_release(&self, tag: &str, version: &str, body: Option<&str>) {
        let base = self.url();
        let assets = [
            format!("SebType-setup-{version}.exe"),
            format!("SebType-setup-{version}-linux-x86_64.sh"),
            format!("SebType-{version}-arm64-v8a.apk"),
        ];
        let asset_objs: Vec<JsonValue> = assets
            .iter()
            .map(|n| {
                json!({
                    "name": n,
                    "size": 1,
                    "browser_download_url": format!("{base}/{n}"),
                })
            })
            .collect();
        let mut obj = json!({
            "tag_name": tag,
            "assets": asset_objs,
        });
        if let Some(b) = body {
            obj["body"] = JsonValue::String(b.to_string());
        }
        *self.release.lock().unwrap() = obj;
    }

    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

impl Drop for ReleaseServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.len() != 2 {
        eprintln!(
            "Usage: sebtype-tools test-update <sebtype-configurator-update-test> <sebtype-configurator>"
        );
        return 2;
    }
    let app = &args[0];
    let shipping = &args[1];
    let xdg_data = match env::var("XDG_DATA_HOME") {
        Ok(v) => v,
        Err(_) => {
            eprintln!("test-update: XDG_DATA_HOME not set");
            return 1;
        }
    };
    let state_path = PathBuf::from(&xdg_data).join("sebtype").join("update.json");

    let server = match ReleaseServer::start() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("test-update: {e}");
            return 1;
        }
    };
    let url = server.url();

    let notify_state = SharedNotify {
        shown: Arc::new(Mutex::new(Vec::new())),
        answer: Arc::new(Mutex::new("default".to_string())),
        conn: Arc::new(Mutex::new(None)),
    };
    let _conn = match zbus::blocking::connection::Builder::session()
        .and_then(|b| b.name(NOTIFY_NAME))
        .and_then(|b| {
            b.serve_at(
                NOTIFY_PATH,
                Notifications {
                    state: notify_state.clone(),
                },
            )
        })
        .and_then(|b| b.build())
    {
        Ok(c) => {
            *notify_state.conn.lock().unwrap() = Some(c.clone());
            c
        }
        Err(e) => {
            eprintln!("test-update: register {NOTIFY_NAME}: {e}");
            return 1;
        }
    };

    let check_updates = |exe: &str, extra_env: &[(&str, &str)]| -> (i32, String) {
        let mut cmd = Command::new(exe);
        cmd.arg("--check-updates")
            .env("SEBTYPE_UPDATE_URL", format!("{url}/latest.json"));
        for &(k, v) in extra_env {
            cmd.env(k, v);
        }
        match cmd.output() {
            Ok(o) => (
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stderr).into_owned(),
            ),
            Err(e) => (-1, format!("spawn failed: {e}")),
        }
    };

    let saved = || -> JsonValue {
        fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}))
    };

    let mut failed = 0usize;
    let mut result = |name: &str, ok: bool, why: &str| {
        if !ok {
            failed += 1;
        }
        println!("{} {name}: {why}", if ok { "PASS" } else { "FAIL" });
    };

    let notes = "### New\n- **Patch notes.** Shown in About.";
    server.set_release("v99.0.0", "99.0.0", Some(&format!("\n  {notes}\n")));
    let (rc, err) = check_updates(app, &[]);
    {
        let n = notify_state.shown.lock().unwrap();
        let ok = rc == 0
            && n.len() == 1
            && n[0].summary.contains("99.0.0")
            && n[0].actions.iter().any(|a| a == "default")
            && n[0].entry == "sebtype-configurator"
            && n[0].timeout == 0
            && !n[0].app.is_empty()
            && !n[0].body.is_empty()
            && err.contains("opening the About page");
        result(
            "update-notified-and-click-opens-about",
            ok,
            &format!("rc {rc}, notifications {n:?}, stderr {:?}", err.trim()),
        );
    }

    let mut s = saved();
    result(
        "update-state-saved",
        s.get("latest").and_then(|v| v.as_str()) == Some("99.0.0")
            && s.get("notes").and_then(|v| v.as_str()) == Some(notes)
            && s.get("notified").and_then(|v| v.as_str()) == Some("99.0.0")
            && s.get("checked").and_then(|v| v.as_i64()).unwrap_or(0) > 0,
        &format!("{s}"),
    );

    let (rc, _err) = check_updates(app, &[]);
    let n_len = notify_state.shown.lock().unwrap().len();
    let r_len = server.request_count();
    result(
        "update-notified-once",
        rc == 0 && n_len == 1 && r_len == 2,
        &format!("rc {rc}, {n_len} notification(s), {r_len} check(s)"),
    );

    s["auto"] = JsonValue::Bool(false);
    let _ = fs::write(&state_path, serde_json::to_string(&s).unwrap());
    let (rc, _err) = check_updates(app, &[]);
    let n_len = notify_state.shown.lock().unwrap().len();
    let r_len = server.request_count();
    result(
        "update-switch-off-checks-nothing",
        rc == 0 && r_len == 2 && n_len == 1,
        &format!("rc {rc}, {r_len} check(s)"),
    );

    s["auto"] = JsonValue::Bool(true);
    s["notified"] = JsonValue::String(String::new());
    s["latest"] = JsonValue::String(String::new());
    let _ = fs::write(&state_path, serde_json::to_string(&s).unwrap());
    server.set_release("v0.1.30-sebtype.208", "0.1.30-sebtype.208", None);
    let (rc, _err) = check_updates(app, &[]);
    let n_len = notify_state.shown.lock().unwrap().len();
    let s_after = saved();
    result(
        "update-old-sebtype-tag-not-newer",
        rc == 0
            && n_len == 1
            && s_after.get("latest").and_then(|v| v.as_str()) == Some("")
            && s_after.get("notes").and_then(|v| v.as_str()) == Some(""),
        &format!("rc {rc}, {s_after}"),
    );

    *notify_state.answer.lock().unwrap() = "close".to_string();
    server.set_release("v99.0.1", "99.0.1", None);
    let (rc, err) = check_updates(app, &[]);
    let n_len = notify_state.shown.lock().unwrap().len();
    result(
        "update-closed-opens-nothing",
        rc == 0 && n_len == 2 && !err.contains("opening"),
        &format!("rc {rc}, stderr {:?}", err.trim()),
    );

    let before = server.request_count();
    let (rc, err) = check_updates(
        shipping,
        &[
            ("HTTPS_PROXY", "http://127.0.0.1:9"),
            ("https_proxy", "http://127.0.0.1:9"),
        ],
    );
    let after = server.request_count();
    let n_len = notify_state.shown.lock().unwrap().len();
    result(
        "update-shipping-build-ignores-test-release",
        rc == 1 && after == before && n_len == 2,
        &format!(
            "rc {rc}, {} request(s) here, stderr {:?}",
            after - before,
            err.trim()
        ),
    );

    if failed > 0 { 1 } else { 0 }
}
