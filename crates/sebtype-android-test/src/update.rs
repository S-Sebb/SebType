use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use regex::Regex;
use serde_json::json;

use crate::adb::{wait_for, Adb, Error, Result};
use crate::checks::SequentialRunner;
use crate::keyboard::{IME, PKG, SETTINGS};
use crate::ui::{find_by_label_or_rid, parse_uiautomator_xml, UiNode};

pub const VERSION: &str = "9.9.9";
pub const DEVICE_PORT: u16 = 8422;

const ABOUT: &[&str] = &["About", "关于", "情報"];
const DONE: &[&str] = &["Done", "完成", "完了"];
const NOT_NOW: &[&str] = &["Not now", "暂不设置", "あとで"];
const CHECK: &[&str] = &["Check for updates", "检查更新", "アップデートを確認"];
const AUTO: &[&str] = &[
    "Check for updates automatically",
    "自动检查更新",
    "アップデートを自動で確認",
];
const AVAILABLE: &[&str] = &[
    "SebType 9.9.9 is available",
    "SebType 9.9.9 已发布",
    "SebType 9.9.9 が利用できます",
];
const ALLOW_NOTIFY: &[&str] = &["com.android.permissioncontroller:id/permission_allow_button"];

pub type RecordedRequest = (String, HashMap<String, String>);

/// Lightweight HTTP/1.1 server serving the fake `v9.9.9` release JSON and APK bytes over `127.0.0.1`.
pub struct ReleaseServer {
    port: u16,
    released: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ReleaseServer {
    /// Prepares `release_dir` with `latest.json` and `SebType-9.9.9-arm64-v8a.apk` (copied from `apk`)
    /// and binds an ephemeral localhost HTTP server.
    pub fn start(apk: &Path, release_dir: &Path, device_port: u16) -> Result<Self> {
        if release_dir.exists() {
            let _ = fs::remove_dir_all(release_dir);
        }
        fs::create_dir_all(release_dir)?;
        let apk_name = format!("SebType-{VERSION}-arm64-v8a.apk");
        fs::copy(apk, release_dir.join(&apk_name))?;

        let latest = json!({
            "tag_name": format!("v{VERSION}"),
            "assets": [
                {
                    "name": format!("SebType-setup-{VERSION}.exe"),
                    "browser_download_url": format!("http://127.0.0.1:{device_port}/missing.exe"),
                },
                {
                    "name": apk_name,
                    "browser_download_url": format!("http://127.0.0.1:{device_port}/{apk_name}"),
                },
            ]
        });
        fs::write(
            release_dir.join("latest.json"),
            serde_json::to_string(&latest)?,
        )?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let released = Arc::new(AtomicBool::new(false));
        let requests: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));

        let dir = release_dir.to_path_buf();
        let released_c = Arc::clone(&released);
        let requests_c = Arc::clone(&requests);
        let shutdown_c = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if shutdown_c.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else {
                    continue;
                };
                let dir_t = dir.clone();
                let rel_t = Arc::clone(&released_c);
                let req_t = Arc::clone(&requests_c);
                thread::spawn(move || {
                    let _ = handle_connection(stream, &dir_t, &rel_t, &req_t);
                });
            }
        });

        Ok(Self {
            port,
            released,
            requests,
            shutdown,
            handle: Some(handle),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn set_released(&self, value: bool) {
        self.released.store(value, Ordering::SeqCst);
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }

    pub fn shutdown(&mut self) {
        if self.shutdown.swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ReleaseServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn handle_connection(
    mut stream: TcpStream,
    dir: &Path,
    released: &AtomicBool,
    requests: &Mutex<Vec<RecordedRequest>>,
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let path = parts[1].to_string();

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    if method == "GET" {
        requests.lock().unwrap().push((path.clone(), headers));
        if path == "/latest.json" && !released.load(Ordering::SeqCst) {
            stream.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
            return stream.flush();
        }
    }

    // Serve static files cleanly without allowing directory traversal.
    let rel = path.trim_start_matches('/');
    if rel.is_empty() || rel.contains("..") || rel.contains('\\') || rel.contains('/') {
        stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )?;
        return stream.flush();
    }

    let file_path = dir.join(rel);
    if !file_path.is_file() {
        stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )?;
        return stream.flush();
    }

    let mut file = File::open(&file_path)?;
    let len = file.metadata()?.len();
    let content_type = if rel.ends_with(".json") {
        "application/json"
    } else if rel.ends_with(".apk") {
        "application/vnd.android.package-archive"
    } else {
        "application/octet-stream"
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    )?;
    if method != "HEAD" {
        std::io::copy(&mut file, &mut stream)?;
    }
    stream.flush()
}

struct UpdateCtx<'a> {
    adb: &'a Adb,
    apk: &'a Path,
    logdir: &'a Path,
    server: &'a ReleaseServer,
}

impl<'a> UpdateCtx<'a> {
    fn nodes(&self) -> Result<Vec<UiNode>> {
        let xml = self.adb.uiautomator_dump(true, false)?;
        parse_uiautomator_xml(&xml)
    }

    fn find(&self, targets: &[&str], existing: Option<&[UiNode]>) -> Result<Vec<(i32, i32)>> {
        let owned;
        let ns = match existing {
            Some(n) => n,
            None => {
                owned = self.nodes()?;
                &owned
            }
        };
        Ok(find_by_label_or_rid(ns, targets)
            .into_iter()
            .filter_map(|n| n.center())
            .collect())
    }

    fn tap_text(&self, targets: &[&str], scroll: bool) -> Result<()> {
        for _ in 0..5 {
            let found = self.find(targets, None)?;
            if let Some(&(x, y)) = found.first() {
                self.adb.input_tap(x, y)?;
                thread::sleep(Duration::from_millis(1500));
                return Ok(());
            }
            if !scroll {
                break;
            }
            self.adb.input_swipe(540, 1800, 540, 900, 400)?;
            thread::sleep(Duration::from_secs(1));
        }
        Err(Error::fail(format!("no {} on the screen", targets[0])))
    }

    fn shown(&self, targets: &[&str]) -> Result<bool> {
        Ok(!self.find(targets, None)?.is_empty())
    }

    fn screenshot(&self, name: &str) -> Result<()> {
        let png = self.adb.screencap_exec_out()?;
        fs::write(self.logdir.join(format!("update-{name}.png")), png)?;
        Ok(())
    }

    fn resumed(&self) -> Result<String> {
        let dump = self
            .adb
            .shell(&["dumpsys", "activity", "activities"])?;
        let re = Regex::new(r"(?:topResumedActivity|mResumedActivity)[=:].*? (\S+/\S+)").unwrap();
        Ok(re
            .captures(&dump)
            .map(|c| c[1].to_string())
            .unwrap_or_default())
    }

    fn install(&self) -> Result<String> {
        self.adb.uninstall(PKG)?;
        self.adb.install(self.apk, false)?;
        let hook_cmd = format!(
            "'mkdir -p files && echo http://127.0.0.1:{DEVICE_PORT}/latest.json > files/update-test-url'"
        );
        self.adb
            .shell(&["run-as", PKG, "sh", "-c", &hook_cmd])?;
        self.adb.reverse(
            &format!("tcp:{DEVICE_PORT}"),
            &format!("tcp:{}", self.server.port()),
        )?;
        wait_for(
            "SebType among the keyboards",
            || {
                let imes = self.adb.shell(&["ime", "list", "-a", "-s"])?;
                Ok(imes.contains(IME).then_some(()))
            },
            30,
            Duration::from_secs(1),
        )?;
        self.adb.shell(&["ime", "enable", IME])?;
        self.adb.shell(&["ime", "set", IME])?;
        Ok(String::new())
    }

    fn open_home(&self) -> Result<()> {
        self.adb.am_start(SETTINGS, &[])?;
        wait_for(
            "the settings' home screen",
            || {
                let ns = self.nodes()?;
                if !self.find(ABOUT, Some(&ns))?.is_empty() {
                    return Ok(Some(()));
                }
                for step in [NOT_NOW, DONE] {
                    if !self.find(step, Some(&ns))?.is_empty() {
                        self.tap_text(step, true)?;
                    }
                }
                Ok(None)
            },
            60,
            Duration::from_secs(1),
        )
    }

    fn about_asks_to_notify(&self) -> Result<String> {
        self.open_home()?;
        self.tap_text(ABOUT, true)?;
        wait_for(
            "Android's notification permission dialog",
            || Ok(self.shown(ALLOW_NOTIFY)?.then_some(())),
            15,
            Duration::from_secs(1),
        )?;
        self.tap_text(ALLOW_NOTIFY, false)?;
        let pkg_dump = self.adb.shell(&["dumpsys", "package", PKG])?;
        if !pkg_dump.contains("POST_NOTIFICATIONS: granted=true") {
            return Err(Error::fail("POST_NOTIFICATIONS not granted after Allow"));
        }
        Ok(String::new())
    }

    fn about_entries(&self) -> Result<String> {
        wait_for(
            "the update entries",
            || Ok((self.shown(CHECK)? && self.shown(AUTO)?).then_some(())),
            10,
            Duration::from_secs(1),
        )?;
        self.screenshot("about")?;
        Ok(String::new())
    }

    fn check_now_finds(&self) -> Result<String> {
        self.server.set_released(true);
        self.tap_text(CHECK, true)?;
        wait_for(
            &format!("{} on About", AVAILABLE[0]),
            || Ok(self.shown(AVAILABLE)?.then_some(())),
            30,
            Duration::from_secs(1),
        )?;
        self.screenshot("about-found")?;
        Ok(String::new())
    }

    fn home_card(&self) -> Result<String> {
        self.adb.input_keyevent("4", true)?;
        wait_for(
            &format!("{} on the home screen", AVAILABLE[0]),
            || Ok((self.shown(AVAILABLE)? && self.shown(ABOUT)?).then_some(())),
            10,
            Duration::from_secs(1),
        )?;
        self.screenshot("home")?;
        Ok(String::new())
    }

    fn request_sends_nothing_else(&self) -> Result<String> {
        let reqs = self.server.requests();
        let asks: Vec<&HashMap<String, String>> = reqs
            .iter()
            .filter(|(path, _)| path == "/latest.json")
            .map(|(_, h)| h)
            .collect();
        let Some(last) = asks.last() else {
            return Err(Error::fail("the server got no check"));
        };
        let sent: HashMap<String, String> = last
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
            .collect();
        let allowed: HashSet<&str> = [
            "host",
            "user-agent",
            "accept",
            "accept-encoding",
            "connection",
        ]
        .into_iter()
        .collect();
        let extra: Vec<&String> = sent
            .keys()
            .filter(|k| !allowed.contains(k.as_str()))
            .collect();
        if sent.get("user-agent").map(String::as_str) != Some("SebType") || !extra.is_empty() {
            return Err(Error::fail(format!("headers {sent:?}")));
        }
        let mut keys: Vec<&str> = sent.keys().map(String::as_str).collect();
        keys.sort_unstable();
        Ok(format!("headers: {}", keys.join(", ")))
    }

    fn daily_notification(&self) -> Result<String> {
        self.adb.input_keyevent("3", true)?;
        self.adb
            .shell(&["cmd", "jobscheduler", "run", "-f", PKG, "422"])?;
        wait_for(
            "the update notification",
            || {
                let dump = self
                    .adb
                    .shell(&["dumpsys", "notification", "--noredact"])?;
                Ok(AVAILABLE.iter().any(|t| dump.contains(t)).then_some(()))
            },
            60,
            Duration::from_secs(1),
        )?;
        thread::sleep(Duration::from_secs(1));
        self.screenshot("status-bar")?;
        self.adb
            .shell(&["cmd", "statusbar", "expand-notifications"])?;
        wait_for(
            "the notification in the shade",
            || Ok(self.shown(AVAILABLE)?.then_some(())),
            10,
            Duration::from_secs(1),
        )?;
        self.screenshot("notification")?;
        Ok(String::new())
    }

    fn process_dies(&self) -> Result<String> {
        let imes = self.adb.shell(&["ime", "list", "-s"])?;
        let other = imes
            .split_whitespace()
            .find(|&i| i != IME)
            .ok_or_else(|| Error::fail("no other keyboard to switch to"))?
            .to_string();
        self.adb.shell(&["ime", "set", &other])?;
        let kill_cmd = format!("'kill -9 $(pidof {PKG})'");
        self.adb
            .shell_unchecked(&["run-as", PKG, "sh", "-c", &kill_cmd])?;
        wait_for(
            "SebType's process gone",
            || {
                let pid = self.adb.shell_unchecked(&["pidof", PKG])?;
                Ok(pid.trim().is_empty().then_some(()))
            },
            15,
            Duration::from_secs(1),
        )?;
        if !self.shown(AVAILABLE)? {
            return Err(Error::fail("the notification went with the process"));
        }
        Ok(format!("keyboard {other}"))
    }

    fn notification_asks_to_allow(&self) -> Result<String> {
        self.tap_text(AVAILABLE, false)?;
        wait_for(
            "Install unknown apps",
            || {
                let top = self.resumed()?;
                Ok(top.starts_with("com.android.settings/").then_some(()))
            },
            20,
            Duration::from_secs(1),
        )?;
        self.screenshot("allow")?;
        Ok(String::new())
    }

    fn allowed_opens_installer(&self) -> Result<String> {
        self.adb
            .shell(&["appops", "set", PKG, "REQUEST_INSTALL_PACKAGES", "allow"])?;
        self.adb.input_keyevent("4", true)?;
        let top = wait_for(
            "Android's install prompt",
            || {
                let r = self.resumed()?;
                Ok(r.contains("packageinstaller").then_some(r))
            },
            120,
            Duration::from_secs(1),
        )?;
        if !self
            .server
            .requests()
            .iter()
            .any(|(path, _)| path.ends_with(".apk"))
        {
            return Err(Error::fail("the APK was never downloaded"));
        }
        wait_for(
            "the install prompt's window",
            || {
                let xml = self.adb.uiautomator_dump(true, false)?;
                Ok(xml.contains("packageinstaller\" ").then_some(()))
            },
            20,
            Duration::from_secs(1),
        )?;
        self.screenshot("install-prompt")?;
        Ok(top)
    }
}

/// Runs the update check and install test suite on `ANDROID_SERIAL`.
pub fn run(debug_apk: &Path, results_path: &Path, logdir: &Path) -> Result<()> {
    let serial = std::env::var("ANDROID_SERIAL")
        .map_err(|_| Error::fail("ANDROID_SERIAL environment variable is not set"))?;
    let adb = Adb::new(serial, Some(logdir.join("update-adb.log")));
    let mut server = ReleaseServer::start(debug_apk, &logdir.join("release"), DEVICE_PORT)?;

    let result = (|| -> Result<()> {
        adb.adb(&["wait-for-device"])?;
        let ctx = UpdateCtx {
            adb: &adb,
            apk: debug_apk,
            logdir,
            server: &server,
        };
        let mut runner = SequentialRunner::new(
            "update",
            results_path.to_path_buf(),
            logdir.to_path_buf(),
        );
        runner.run_check("install", Some(&adb), || ctx.install())?;
        runner.run_check("about-asks-to-notify", Some(&adb), || {
            ctx.about_asks_to_notify()
        })?;
        runner.run_check("about-entries", Some(&adb), || ctx.about_entries())?;
        runner.run_check("check-now-finds", Some(&adb), || ctx.check_now_finds())?;
        runner.run_check("home-card", Some(&adb), || ctx.home_card())?;
        runner.run_check("request-sends-nothing-else", Some(&adb), || {
            ctx.request_sends_nothing_else()
        })?;
        runner.run_check("daily-notification", Some(&adb), || {
            ctx.daily_notification()
        })?;
        runner.run_check("process-dies", Some(&adb), || ctx.process_dies())?;
        runner.run_check("notification-asks-to-allow", Some(&adb), || {
            ctx.notification_asks_to_allow()
        })?;
        runner.run_check("allowed-opens-installer", Some(&adb), || {
            ctx.allowed_opens_installer()
        })?;
        Ok(())
    })();

    let _ = adb.input_keyevent("4", false);
    let _ = adb.shell_unchecked(&["cmd", "statusbar", "collapse"]);
    let _ = adb.reverse_remove(&format!("tcp:{DEVICE_PORT}"));
    let _ = adb.uninstall(PKG);
    server.shutdown();

    result
}
