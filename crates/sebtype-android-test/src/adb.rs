use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum Error {
    Fail(String),
    Skip(String),
    /// SebType started, crashed, or hung where it should have come up: not a Fail, so no retry hides it.
    Fault(String),
}

impl Error {
    pub fn fail(msg: impl Into<String>) -> Self {
        Self::Fail(msg.into())
    }

    pub fn skip(msg: impl Into<String>) -> Self {
        Self::Skip(msg.into())
    }

    pub fn fault(msg: impl Into<String>) -> Self {
        Self::Fault(msg.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fail(msg) | Self::Skip(msg) | Self::Fault(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Fault(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Fault(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// POSIX shell single-quote escaping, matching Python's `shlex.quote`.
pub fn sh_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".to_string();
    }
    if s.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'_' | b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-'
            )
    }) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// Polls `f` every `interval` until it returns `Ok(Some(v))`, errors, or `timeout_secs` elapses.
pub fn wait_for<T, F>(what: &str, mut f: F, timeout_secs: u64, interval: Duration) -> Result<T>
where
    F: FnMut() -> Result<Option<T>>,
{
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Some(value) = f()? {
            return Ok(value);
        }
        if Instant::now() > deadline {
            return Err(Error::fail(format!(
                "timed out after {timeout_secs}s waiting for {what}"
            )));
        }
        thread::sleep(interval);
    }
}

/// Minimal ADB execution interface allowing unit tests to inject a fake device cleanly.
pub trait AdbRunner {
    fn run(&self, args: &[&str], timeout: Duration, check: bool) -> Result<String>;
}

impl AdbRunner for Adb {
    fn run(&self, args: &[&str], timeout: Duration, check: bool) -> Result<String> {
        Adb::run(self, args, timeout, check)
    }
}

/// Typed ADB client wrapping `adb -s <serial>` with timeout handling and optional command logging.
#[derive(Debug, Clone)]
pub struct Adb {
    adb_bin: PathBuf,
    serial: String,
    log_path: Option<PathBuf>,
}

fn tail_chars(s: &str, max_chars: usize) -> &str {
    let total = s.chars().count();
    if total <= max_chars {
        return s;
    }
    match s.char_indices().nth(total - max_chars) {
        Some((idx, _)) => &s[idx..],
        None => s,
    }
}

impl Adb {
    pub fn new(serial: impl Into<String>, log_path: Option<PathBuf>) -> Self {
        Self {
            adb_bin: PathBuf::from("adb"),
            serial: serial.into(),
            log_path,
        }
    }

    pub fn with_bin(
        adb_bin: impl Into<PathBuf>,
        serial: impl Into<String>,
        log_path: Option<PathBuf>,
    ) -> Self {
        Self {
            adb_bin: adb_bin.into(),
            serial: serial.into(),
            log_path,
        }
    }

    pub fn serial(&self) -> &str {
        &self.serial
    }

    fn exec_raw(&self, args: &[&str], timeout: Duration) -> Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
        let mut child = {
            let mut attempts = 0usize;
            loop {
                match Command::new(&self.adb_bin)
                    .arg("-s")
                    .arg(&self.serial)
                    .args(args)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                {
                    Ok(c) => break c,
                    Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 10 => {
                        attempts += 1;
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => {
                        return Err(Error::fault(format!(
                            "failed to spawn {}: {e}",
                            self.adb_bin.display()
                        )));
                    }
                }
            }
        };

        let mut stdout_pipe = child.stdout.take().expect("piped stdout");
        let mut stderr_pipe = child.stderr.take().expect("piped stderr");

        let stdout_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buf);
            buf
        });
        let stderr_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr_pipe.read_to_end(&mut buf);
            buf
        });

        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(Error::fault(format!(
                            "adb {} timed out after {}s",
                            args.join(" "),
                            timeout.as_secs()
                        )));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::fault(format!("adb wait failed: {e}")));
                }
            }
        };

        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        Ok((status, stdout, stderr))
    }

    pub fn run_bytes(&self, args: &[&str], timeout: Duration, check: bool) -> Result<Vec<u8>> {
        let (status, stdout, stderr) = self.exec_raw(args, timeout)?;
        if !status.success() && check {
            let err_text = String::from_utf8_lossy(&stderr);
            let out_text = String::from_utf8_lossy(&stdout);
            let detail = if !err_text.trim().is_empty() {
                err_text.trim()
            } else {
                out_text.trim()
            };
            return Err(Error::fault(format!(
                "adb {} failed: {detail}",
                args.join(" ")
            )));
        }
        Ok(stdout)
    }

    pub fn run(&self, args: &[&str], timeout: Duration, check: bool) -> Result<String> {
        let (status, stdout_bytes, stderr_bytes) = self.exec_raw(args, timeout)?;
        let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
        let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();

        if let Some(ref log_path) = self.log_path {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_path) {
                let _ = write!(
                    f,
                    "$ adb {}\n{}{}\n",
                    args.join(" "),
                    tail_chars(&stdout, 2000),
                    tail_chars(&stderr, 2000)
                );
            }
        }

        if check && !status.success() {
            let detail = if !stderr.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            };
            return Err(Error::fault(format!(
                "adb {} failed: {detail}",
                args.join(" ")
            )));
        }

        Ok(stdout)
    }

    pub fn adb(&self, args: &[&str]) -> Result<String> {
        self.run(args, Duration::from_secs(120), true)
    }

    pub fn adb_unchecked(&self, args: &[&str]) -> Result<String> {
        self.run(args, Duration::from_secs(120), false)
    }

    pub fn adb_timeout(&self, args: &[&str], timeout_secs: u64) -> Result<String> {
        self.run(args, Duration::from_secs(timeout_secs), true)
    }

    pub fn shell(&self, args: &[&str]) -> Result<String> {
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push("shell");
        full.extend_from_slice(args);
        self.adb(&full)
    }

    pub fn shell_unchecked(&self, args: &[&str]) -> Result<String> {
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push("shell");
        full.extend_from_slice(args);
        self.adb_unchecked(&full)
    }

    /// Runs `cmd` via `su 0 sh -c <quoted>` so pipelines and compound commands all run as root.
    pub fn root(&self, cmd: &str) -> Result<String> {
        let su_cmd = format!("su 0 sh -c {}", sh_quote(cmd));
        self.adb(&["shell", &su_cmd])
    }

    pub fn install(&self, apk: &Path, replace: bool) -> Result<String> {
        let apk_str = apk.to_string_lossy();
        if replace {
            self.adb_timeout(&["install", "-r", &apk_str], 300)
        } else {
            self.adb_timeout(&["install", &apk_str], 300)
        }
    }

    pub fn uninstall(&self, pkg: &str) -> Result<String> {
        self.adb_unchecked(&["uninstall", pkg])
    }

    pub fn push(&self, local: &Path, remote: &str) -> Result<String> {
        let local_str = local.to_string_lossy();
        self.adb(&["push", &local_str, remote])
    }

    pub fn pull(&self, remote: &str, local: &Path) -> Result<String> {
        let local_str = local.to_string_lossy();
        self.adb(&["pull", remote, &local_str])
    }

    pub fn reverse(&self, remote: &str, local: &str) -> Result<String> {
        self.adb(&["reverse", remote, local])
    }

    pub fn reverse_remove(&self, remote: &str) -> Result<String> {
        self.adb_unchecked(&["reverse", "--remove", remote])
    }

    pub fn logcat_clear(&self) -> Result<String> {
        self.adb(&["logcat", "-c"])
    }

    pub fn logcat_dump(&self) -> Result<String> {
        self.adb_unchecked(&["logcat", "-d"])
    }

    pub fn screencap_exec_out(&self) -> Result<Vec<u8>> {
        self.run_bytes(
            &["exec-out", "screencap", "-p"],
            Duration::from_secs(60),
            false,
        )
    }

    /// Captures the raw uncompressed framebuffer via `adb exec-out screencap`.
    pub fn screencap_raw(&self) -> Result<Vec<u8>> {
        self.run_bytes(&["exec-out", "screencap"], Duration::from_secs(60), true)
    }

    pub fn screencap_pull(&self, local: &Path) -> Result<()> {
        self.shell(&["screencap -p /sdcard/sebtype-shot.png"])?;
        self.pull("/sdcard/sebtype-shot.png", local)?;
        Ok(())
    }

    pub fn uiautomator_dump(&self, windows: bool, compressed: bool) -> Result<String> {
        let mut args = vec!["shell", "uiautomator", "dump"];
        if compressed {
            args.push("--compressed");
        }
        if windows {
            args.push("--windows");
        }
        args.push("/sdcard/sebtype-ui.xml");
        self.adb(&args)?;
        self.adb(&["shell", "cat", "/sdcard/sebtype-ui.xml"])
    }

    pub fn am_start(&self, component: &str, extra_args: &[&str]) -> Result<String> {
        let mut args = vec![
            "shell",
            "am",
            "start",
            "-W",
            "-f",
            "0x10008000",
            "-n",
            component,
        ];
        args.extend_from_slice(extra_args);
        self.adb(&args)
    }

    pub fn input_tap(&self, x: i32, y: i32) -> Result<()> {
        let xs = x.to_string();
        let ys = y.to_string();
        self.adb(&["shell", "input", "tap", &xs, &ys])?;
        Ok(())
    }

    pub fn input_swipe(&self, x1: i32, y1: i32, x2: i32, y2: i32, duration_ms: u32) -> Result<()> {
        let a = x1.to_string();
        let b = y1.to_string();
        let c = x2.to_string();
        let d = y2.to_string();
        let dur = duration_ms.to_string();
        self.adb(&["shell", "input", "swipe", &a, &b, &c, &d, &dur])?;
        Ok(())
    }

    pub fn input_keyevent(&self, key: &str, check: bool) -> Result<()> {
        self.run(
            &["shell", "input", "keyevent", key],
            Duration::from_secs(120),
            check,
        )?;
        Ok(())
    }

    pub fn input_motionevent(&self, action: &str, x: i32, y: i32, check: bool) -> Result<()> {
        let xs = x.to_string();
        let ys = y.to_string();
        self.run(
            &["shell", "input", "motionevent", action, &xs, &ys],
            Duration::from_secs(120),
            check,
        )?;
        Ok(())
    }

    pub fn spawn(&self, args: &[&str]) -> Result<Child> {
        Command::new(&self.adb_bin)
            .arg("-s")
            .arg(&self.serial)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Error::fault(format!("failed to spawn {}: {e}", self.adb_bin.display())))
    }
}
