//! PC update transport, download, elevation helper, release-notes conversion, and desktop
//! notifications (#422, #764, #766, #768, #862) over [`sebtype_client::update`].

use crate::platform;
use sebtype_client::update::notify_once;
#[cfg(not(windows))]
pub use sebtype_client::update::parse;
pub use sebtype_client::update::{
    apply_check, format_download_progress, newer, now, parse_notes, parse_release,
    parse_releases_page, sha256, sha256_file, should_auto_refresh, Asset, Available, NoteLine,
    ReleaseEntry, Update, API, DOWNLOADS, RELEASES_API,
};
use std::{
    fs,
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// The installed version: SebType's one version (VERSION, #420), built in.
pub const BUILT: &str = env!("SEBTYPE_VERSION");

fn file() -> PathBuf {
    platform::sebtype_dir().join("update.json")
}

pub fn load() -> Update {
    sebtype_client::update::load_in(&file())
}

pub fn save(u: &Update) -> io::Result<()> {
    sebtype_client::update::save_in(&file(), u)
}

/// Converts parsed release notes into `sebtype_ui::model::NoteLine` blocks (preserving inline bold
/// spans while stripping raw backticks so CJK glyphs stay in the body font, #764).
pub fn to_ui_notes(markdown: &str) -> Vec<sebtype_ui::model::NoteLine> {
    parse_notes(markdown)
        .into_iter()
        .map(|line| match line {
            NoteLine::Heading(h) => sebtype_ui::model::NoteLine::Heading(h),
            NoteLine::Bullet(spans) => sebtype_ui::model::NoteLine::Bullet(
                spans
                    .into_iter()
                    .map(|s| sebtype_ui::model::NoteSpan {
                        text: s.text,
                        bold: s.bold,
                    })
                    .collect(),
            ),
            NoteLine::Text(spans) => sebtype_ui::model::NoteLine::Text(
                spans
                    .into_iter()
                    .map(|s| sebtype_ui::model::NoteSpan {
                        text: s.text,
                        bold: s.bold,
                    })
                    .collect(),
            ),
        })
        .collect()
}

/// A test's release served on this PC: `http://127.0.0.1:<port>/<path>`, nothing else (no other host,
/// no user part). Its assets then come from the same server.
#[cfg(any(test, feature = "update-test"))]
fn local(url: &str) -> Option<(String, String)> {
    let (authority, _) = url.strip_prefix("http://")?.split_once('/')?;
    let port = authority.strip_prefix("127.0.0.1:")?;
    (!port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit()))
        .then(|| (url.to_string(), format!("http://127.0.0.1:{port}/")))
}

/// Where releases come from: GitHub. Only the tests' builds (the `update-test` feature,
/// `pc/configurator/build.sh`) take `SEBTYPE_UPDATE_URL`, a release served on this PC.
fn source() -> (String, String) {
    #[cfg(any(test, feature = "update-test"))]
    if let Some(s) = std::env::var("SEBTYPE_UPDATE_URL")
        .ok()
        .and_then(|u| local(&u))
    {
        return s;
    }
    (API.into(), DOWNLOADS.into())
}

const MAX_REDIRECTS: usize = 10;
const MAX_RELEASE_JSON_BYTES: usize = 16 * 1024 * 1024;
static HEADER_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RedirectPolicy {
    /// Production: every redirect hop must remain `https://`.
    HttpsOnly,
    /// `update-test` builds: every redirect hop must remain `http://127.0.0.1:<port>/...`.
    #[cfg(any(test, feature = "update-test"))]
    LocalLoopbackOnly,
    /// Unit-test only: allows mock `http://` hosts routed through a local forward proxy.
    #[cfg(test)]
    AnyHttpForUnitTest,
}

fn redirect_policy_for(initial_url: &str) -> RedirectPolicy {
    if initial_url.starts_with("https://") {
        RedirectPolicy::HttpsOnly
    } else {
        #[cfg(any(test, feature = "update-test"))]
        {
            RedirectPolicy::LocalLoopbackOnly
        }
        #[cfg(not(any(test, feature = "update-test")))]
        {
            RedirectPolicy::HttpsOnly
        }
    }
}

struct TempHeaderFile(PathBuf);
impl TempHeaderFile {
    fn create() -> io::Result<Self> {
        let dir = {
            let preferred = platform::updates_dir();
            if fs::create_dir_all(&preferred).is_ok() {
                preferred
            } else {
                std::env::temp_dir()
            }
        };
        let pid = std::process::id();
        for _ in 0..32 {
            let seq = HEADER_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = dir.join(format!("sebtype-hdr-{pid}-{seq}.tmp"));
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            match opts.open(&path) {
                Ok(_file) => {
                    // Close immediately so Windows curl.exe can open it with -D without a sharing conflict.
                    return Ok(Self(path));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create temporary header file",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempHeaderFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// curl, which Linux and Windows (10 and later, System32) both have: no curlrc, https only
/// (except to the tests' server on this PC), headers dumped to a separate file so stdout carries
/// pure body bytes (never headers or chunked HTTP trailers), and redirects disabled so each hop
/// re-resolves OS system proxy and bypass rules against its exact destination URL (#862).
fn curl_hop(
    url: &str,
    decision: &crate::proxy::ProxyDecision,
    header_path: &Path,
) -> (Command, Option<String>) {
    let mut c = Command::new("curl");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
    let proto = if url.starts_with("https://") {
        "=https"
    } else {
        "=http"
    };
    c.args([
        "-q",
        "-sS",
        "--no-buffer",
        "--suppress-connect-headers",
        "--max-redirs",
        "0",
        "--proto",
        proto,
        "--proto-redir",
        proto,
        "-A",
        "SebType-Configurator",
    ]);
    c.arg("-D").arg(header_path);
    let injected_proxy = match decision {
        crate::proxy::ProxyDecision::UseSystem(resolved) => {
            crate::proxy::apply_resolved_to_curl(&mut c, url, resolved);
            resolved.proxy_url.clone()
        }
        _ => None,
    };
    (c, injected_proxy)
}

#[derive(Debug, PartialEq, Eq)]
struct HttpHead {
    status: u16,
    location: Option<String>,
}

fn parse_http_status(line: &str) -> Option<u16> {
    let mut parts = line.split_whitespace();
    let proto = parts.next()?;
    if !proto.starts_with("HTTP/") {
        return None;
    }
    let code = parts.next()?;
    (code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()))
        .then(|| code.parse::<u16>().ok())
        .flatten()
}

fn read_line_bounded<R: io::BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<usize> {
    let mut total = 0usize;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(total);
        }
        let newline = buf.iter().position(|&b| b == b'\n');
        let take = newline.map_or(buf.len(), |p| p + 1);
        if total + take > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP response headers too large",
            ));
        }
        out.extend_from_slice(&buf[..take]);
        reader.consume(take);
        total += take;
        if newline.is_some() {
            return Ok(total);
        }
    }
}

/// Parses HTTP response header block(s) dumped via `-D`, skipping any `1xx` interim responses and
/// ignoring any trailing HTTP chunked trailers after the final blank line.
fn read_http_head<R: io::BufRead>(reader: &mut R) -> io::Result<HttpHead> {
    const MAX_HEADER_BYTES: usize = 64 * 1024;
    let mut total_read = 0usize;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = read_line_bounded(
            reader,
            &mut line,
            MAX_HEADER_BYTES.saturating_sub(total_read),
        )?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "empty HTTP response",
            ));
        }
        total_read += n;
        let status_line = String::from_utf8_lossy(&line);
        let status_line = status_line.trim_end_matches(['\r', '\n']);
        let status = parse_http_status(status_line).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected HTTP status line: {status_line}"),
            )
        })?;
        let mut location = None;
        loop {
            line.clear();
            let n = read_line_bounded(
                reader,
                &mut line,
                MAX_HEADER_BYTES.saturating_sub(total_read),
            )?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated HTTP headers",
                ));
            }
            total_read += n;
            let hdr = String::from_utf8_lossy(&line);
            let hdr = hdr.trim_end_matches(['\r', '\n']);
            if hdr.is_empty() {
                break;
            }
            if let Some((name, val)) = hdr.split_once(':') {
                if name.trim().eq_ignore_ascii_case("location") {
                    location = Some(val.trim().to_string());
                }
            }
        }
        if (100..200).contains(&status) {
            continue;
        }
        return Ok(HttpHead { status, location });
    }
}

fn read_header_file(path: &Path) -> io::Result<HttpHead> {
    const MAX_HEADER_FILE_BYTES: u64 = 128 * 1024;
    let file = fs::File::open(path)?;
    let mut limited = io::BufReader::new(file.take(MAX_HEADER_FILE_BYTES));
    read_http_head(&mut limited)
}

fn has_valid_uri_scheme(loc: &str) -> Option<(&str, &str)> {
    let sep = loc.find("://")?;
    let scheme = &loc[..sep];
    if scheme.is_empty() || scheme.contains(['/', '?', '#']) {
        return None;
    }
    let mut bytes = scheme.bytes();
    if !bytes.next()?.is_ascii_alphabetic() {
        return None;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        return None;
    }
    Some((scheme, &loc[sep + 3..]))
}

/// Resolves an HTTP `Location` header against `base_url`, enforcing `policy` (`https://` in
/// production; `http://127.0.0.1:<port>/...` in `update-test`).
fn resolve_redirect_url(
    base_url: &str,
    location: &str,
    policy: RedirectPolicy,
) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() || loc.chars().any(char::is_control) {
        return Err("invalid redirect Location header".into());
    }
    let loc = loc.split('#').next().unwrap_or("");
    if loc.is_empty() {
        return Err("invalid redirect Location header".into());
    }
    let (base_scheme, base_rest) = base_url
        .split_once("://")
        .ok_or_else(|| "invalid base URL".to_string())?;
    let auth_end = base_rest.find(['/', '?', '#']).unwrap_or(base_rest.len());
    let origin = format!(
        "{}://{}",
        base_scheme.to_ascii_lowercase(),
        &base_rest[..auth_end]
    );
    let base_path = base_rest[auth_end..].split(['?', '#']).next().unwrap_or("");

    let candidate = if let Some((scheme, rest)) = has_valid_uri_scheme(loc) {
        format!("{}://{rest}", scheme.to_ascii_lowercase())
    } else if loc.starts_with("//") {
        format!("{}:{loc}", base_scheme.to_ascii_lowercase())
    } else if loc.starts_with('/') {
        format!("{origin}{loc}")
    } else if loc.starts_with('?') {
        format!("{origin}{base_path}{loc}")
    } else {
        let dir = match base_path.rfind('/') {
            Some(pos) => &base_path[..=pos],
            None => "/",
        };
        format!("{origin}{dir}{loc}")
    };

    let allowed = match policy {
        RedirectPolicy::HttpsOnly => {
            candidate.starts_with("https://")
                && crate::proxy::parse_url_target(&candidate).is_some()
        }
        #[cfg(any(test, feature = "update-test"))]
        RedirectPolicy::LocalLoopbackOnly => local(&candidate).is_some(),
        #[cfg(test)]
        RedirectPolicy::AnyHttpForUnitTest => {
            candidate.starts_with("http://") && crate::proxy::parse_url_target(&candidate).is_some()
        }
    };
    if !allowed {
        return Err(format!("disallowed redirect target: {candidate}"));
    }
    Ok(candidate)
}

enum HopBodyError {
    Custom(String),
    Io(io::Error),
}

/// Executes an HTTP GET across up to `MAX_REDIRECTS` hops, evaluating proxy/bypass settings fresh
/// for each hop's exact URL, reading headers from a separate `-D` file so stdout carries pure body
/// bytes (no headers or chunked HTTP trailers), and streaming the final `2xx` body through
/// `on_body` with zero extra buffering.
fn fetch_with_redirects<F, W>(
    initial_url: &str,
    max_time_secs: u32,
    extra_headers: &[&str],
    policy: RedirectPolicy,
    resolve_proxy: F,
    mut on_body: W,
) -> Result<(), String>
where
    F: Fn(&str) -> crate::proxy::ProxyDecision,
    W: FnMut(&mut std::process::ChildStdout) -> Result<(), HopBodyError>,
{
    let mut current_url = initial_url.to_string();
    let max_time = max_time_secs.to_string();

    for hop in 0..=MAX_REDIRECTS {
        let header_file = TempHeaderFile::create().map_err(|e| format!("temp header file: {e}"))?;
        let decision = resolve_proxy(&current_url);
        let (mut cmd, injected_proxy) = curl_hop(&current_url, &decision, header_file.path());
        cmd.args(["--max-time", &max_time]);
        for h in extra_headers {
            cmd.args(["-H", h]);
        }
        let mut child = cmd
            .arg(&current_url)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("curl: {e}"))?;
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let stderr_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_string()
        });

        // Wait until curl flushes the final response header block to `-D` (happens before body
        // streaming begins) or exits.
        let mut exited_early: Option<std::process::ExitStatus> = None;
        let head = loop {
            if let Ok(h) = read_header_file(header_file.path()) {
                break h;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    exited_early = Some(status);
                    match read_header_file(header_file.path()) {
                        Ok(h) => break h,
                        Err(head_err) => {
                            drop(stdout);
                            let stderr_text = stderr_thread.join().unwrap_or_default();
                            if !status.success() && !stderr_text.is_empty() {
                                return Err(crate::proxy::sanitize_error_with_proxy(
                                    &stderr_text,
                                    injected_proxy.as_deref(),
                                ));
                            }
                            return Err(head_err.to_string());
                        }
                    }
                }
                Ok(None) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => {
                    drop(stdout);
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stderr_thread.join();
                    return Err(format!("curl: {e}"));
                }
            }
        };

        if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
            drop(stdout);
            if exited_early.is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = stderr_thread.join();
            let Some(loc) = head.location.as_deref() else {
                return Err(format!("HTTP {} without Location header", head.status));
            };
            if hop == MAX_REDIRECTS {
                return Err("too many redirects".into());
            }
            current_url = resolve_redirect_url(&current_url, loc, policy)?;
            continue;
        }

        if !(200..300).contains(&head.status) {
            drop(stdout);
            if exited_early.is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let stderr_text = stderr_thread.join().unwrap_or_default();
            return Err(if !stderr_text.is_empty() {
                crate::proxy::sanitize_error_with_proxy(&stderr_text, injected_proxy.as_deref())
            } else {
                format!("HTTP {}", head.status)
            });
        }

        let body_res = on_body(&mut stdout);
        drop(stdout);
        let status = match exited_early {
            Some(s) => Ok(s),
            None => {
                if body_res.is_err() {
                    let _ = child.kill();
                }
                child.wait().map_err(|e| format!("curl: {e}"))
            }
        };
        let stderr_text = stderr_thread.join().unwrap_or_default();

        match body_res {
            Err(HopBodyError::Custom(msg)) => return Err(msg),
            Err(HopBodyError::Io(e)) => return Err(e.to_string()),
            Ok(()) => {}
        }
        let status = status?;
        if !status.success() {
            return Err(if stderr_text.is_empty() {
                format!("the download exited with {status}")
            } else {
                crate::proxy::sanitize_error_with_proxy(&stderr_text, injected_proxy.as_deref())
            });
        }
        return Ok(());
    }
    Err("too many redirects".into())
}

pub const RELEASES_PER_PAGE: u32 = 10;

fn releases_page_url(page: u32, per_page: u32) -> String {
    #[cfg(any(test, feature = "update-test"))]
    {
        if let Some((u, _)) = std::env::var("SEBTYPE_RELEASES_URL")
            .ok()
            .and_then(|v| local(&v))
        {
            let sep = if u.contains('?') { '&' } else { '?' };
            return format!("{u}{sep}per_page={per_page}&page={page}");
        }
        if let Some((u, origin)) = std::env::var("SEBTYPE_UPDATE_URL")
            .ok()
            .and_then(|v| local(&v))
        {
            let base = u
                .strip_suffix("/latest")
                .map(str::to_string)
                .unwrap_or_else(|| format!("{origin}releases"));
            let sep = if base.contains('?') { '&' } else { '?' };
            return format!("{base}{sep}per_page={per_page}&page={page}");
        }
    }
    format!("{RELEASES_API}?per_page={per_page}&page={page}")
}

fn fetch_github_json(url: &str) -> Result<Vec<u8>, String> {
    let policy = redirect_policy_for(url);
    let mut body = Vec::new();
    fetch_with_redirects(
        url,
        30,
        &["Accept: application/vnd.github+json"],
        policy,
        crate::proxy::resolve_for_url,
        |reader| {
            let mut buf = [0u8; 16 * 1024];
            loop {
                let n = reader.read(&mut buf).map_err(HopBodyError::Io)?;
                if n == 0 {
                    break;
                }
                if body.len().saturating_add(n) > MAX_RELEASE_JSON_BYTES {
                    return Err(HopBodyError::Custom(
                        "GitHub's answer was unexpectedly large".into(),
                    ));
                }
                body.extend_from_slice(&buf[..n]);
            }
            Ok(())
        },
    )?;
    Ok(body)
}

fn latest_release() -> Result<Vec<u8>, String> {
    let (api, _) = source();
    fetch_github_json(&api)
}

/// Fetches one paginated page of published GitHub releases (`per_page = 10`, 1-indexed `page`),
/// returning `(entries, has_more)` using the exact same proxy, TLS, and redirect checks as `check`.
pub fn fetch_releases_page(page: u32) -> Result<(Vec<ReleaseEntry>, bool), String> {
    let url = releases_page_url(page.max(1), RELEASES_PER_PAGE);
    let json = fetch_github_json(&url)?;
    let (entries, raw_count) = parse_releases_page(&json)?;
    Ok((entries, raw_count >= RELEASES_PER_PAGE as usize))
}

/// The newer release and what this PC would install from it, or None when the installed one is current.
/// A release without this PC's files counts as none.
pub fn check() -> Result<Option<Available>, String> {
    let json = latest_release()?;
    parse_release(
        &json,
        &platform::installed_version(),
        cfg!(windows),
        std::env::consts::ARCH,
    )
}

/// A new folder for one install's downloads, which only this account can use: in updates_dir (the
/// account's runtime folder on Linux, SebType's on Windows), where older ones are removed.
pub fn private_dir() -> io::Result<PathBuf> {
    let parent = platform::updates_dir();
    fs::create_dir_all(&parent)?;
    for old in fs::read_dir(&parent)?.flatten() {
        if old.file_name().to_string_lossy().starts_with("update-") {
            let _ = fs::remove_dir_all(old.path());
        }
    }
    #[cfg(unix)]
    let b = {
        let mut b = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b
    };
    #[cfg(not(unix))]
    let b = fs::DirBuilder::new();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let dir = parent.join(format!("update-{}-{nanos}", std::process::id()));
    b.create(&dir)?; // a new one: fails when it exists
    Ok(dir)
}

/// A downloaded file and the SHA-256 it was checked against, which the install checks again.
pub type Download = (PathBuf, String);

/// Downloads the assets into dir while reporting `(downloaded_bytes, total_bytes)` progress (#766).
/// Preserves every integrity check: host prefix, exact byte size, and SHA-256.
pub fn download_with_progress(
    assets: &[Asset],
    dir: &Path,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<Vec<Download>, String> {
    let (_, downloads) = source();
    let total: u64 = assets.iter().map(|a| a.size).sum();
    let mut done_assets: u64 = 0;
    on_progress(0, total);
    let mut results = Vec::with_capacity(assets.len());
    for a in assets {
        let url = &a.browser_download_url;
        if !url.starts_with(&downloads) {
            return Err(format!("{} isn't from {downloads}", a.name));
        }
        let sha = sha256(a)?;
        let (part, path) = (dir.join(format!("{}.part", a.name)), dir.join(&a.name));
        let policy = redirect_policy_for(url);
        let download_res = fetch_with_redirects(
            url,
            1800,
            &[],
            policy,
            crate::proxy::resolve_for_url,
            |reader| {
                let file = fs::File::create(&part).map_err(HopBodyError::Io)?;
                let mut writer = BufWriter::with_capacity(64 * 1024, file);
                let mut buf = [0u8; 64 * 1024];
                let mut asset_bytes: u64 = 0;
                let mut last_report = Instant::now();
                let mut last_pct: Option<u64> = None;
                loop {
                    let n = reader.read(&mut buf).map_err(HopBodyError::Io)?;
                    if n == 0 {
                        break;
                    }
                    asset_bytes = asset_bytes.saturating_add(n as u64);
                    if asset_bytes > a.size {
                        return Err(HopBodyError::Custom(format!(
                            "{}: {asset_bytes} bytes, not {}",
                            a.name, a.size
                        )));
                    }
                    writer.write_all(&buf[..n]).map_err(HopBodyError::Io)?;
                    let cur = done_assets.saturating_add(asset_bytes);
                    let pct = (total > 0).then(|| cur.saturating_mul(100) / total);
                    if pct != last_pct || last_report.elapsed() >= Duration::from_millis(80) {
                        on_progress(cur, total);
                        last_pct = pct;
                        last_report = Instant::now();
                    }
                }
                writer.flush().map_err(HopBodyError::Io)?;
                Ok(())
            },
        );
        if let Err(e) = download_res {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        let size = fs::metadata(&part).map_or(0, |m| m.len());
        let got = sha256_file(&part).map_err(|e| {
            let _ = fs::remove_file(&part);
            e.to_string()
        })?;
        let wrong = if size != a.size {
            Some(format!("{}: {size} bytes, not {}", a.name, a.size))
        } else {
            (got != sha).then(|| format!("{}: its SHA-256 isn't the release's", a.name))
        };
        if let Some(e) = wrong {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        fs::rename(&part, &path).map_err(|e| {
            let _ = fs::remove_file(&part);
            e.to_string()
        })?;
        done_assets = done_assets.saturating_add(a.size);
        on_progress(done_assets, total);
        results.push((path, sha));
    }
    Ok(results)
}

/// Saves a fresh GitHub check result into `update.json` and returns the updated state (#765).
pub fn save_check(found: Option<&Available>) -> Update {
    let mut u = load();
    apply_check(&mut u, found, now());
    let _ = save(&u);
    u
}

/// Checks and keeps the outcome: the newer version and its release notes, if any.
pub fn check_and_save() -> Result<Option<String>, String> {
    let found = check()?;
    save_check(found.as_ref());
    Ok(found.map(|a| a.version))
}

/// Waits for `update-user.ps1` to finish pre-UAC steps and report `"approved"`, `"cancelled"`, or
/// `"error: ..."` on stdout while draining stderr so errors are never discarded and Configurator
/// never wedges on `Installing…` (#768).
///
/// `pre_uac_timeout` bounds only the phase before `update-user.ps1` prints `"elevating"` (stopping
/// the server and `setup.ps1 -User -Save`). Once `"elevating"` arrives, UAC is on screen and we
/// wait for its outcome without killing the helper mid-elevation so an approved installer can never
/// race with retry/cleanup.
#[cfg(any(windows, test))]
pub fn await_approval(
    child: &mut std::process::Child,
    pre_uac_timeout: Duration,
    mut on_elevating: impl FnMut(),
) -> io::Result<()> {
    use std::io::BufRead;
    use std::sync::{mpsc, Arc, Mutex};

    const MAX_STDERR: usize = 4096;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("update helper has no stdout"))?;
    let stderr = child.stderr.take();

    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let (stderr_done_tx, stderr_done_rx) = mpsc::channel::<()>();
    let has_stderr = stderr.is_some();
    if let Some(mut err) = stderr {
        let buf = stderr_buf.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 1024];
            let mut raw = Vec::new();
            while let Ok(n) = err.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                if raw.len() < MAX_STDERR {
                    let take = n.min(MAX_STDERR - raw.len());
                    raw.extend_from_slice(&chunk[..take]);
                    if let Ok(mut guard) = buf.lock() {
                        *guard = String::from_utf8_lossy(&raw).trim().to_string();
                    }
                }
            }
            let _ = stderr_done_tx.send(());
        });
    }

    let (tx, rx) = mpsc::channel::<io::Result<Option<String>>>();
    std::thread::spawn(move || {
        let mut reader = io::BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = tx.send(Ok(None));
                    return;
                }
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let done = trimmed != "elevating";
                    if tx.send(Ok(Some(trimmed.to_string()))).is_err() || done {
                        return;
                    }
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            }
        }
    });

    let reap =
        |child: &mut std::process::Child, kill_now: bool| -> Option<std::process::ExitStatus> {
            if kill_now {
                let _ = child.kill();
                return child.wait().ok();
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => return Some(status),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    _ => {
                        let _ = child.kill();
                        return child.wait().ok();
                    }
                }
            }
        };

    let collect_stderr = || -> String {
        if has_stderr {
            // Bounded wait so a grandchild inheriting the stderr handle can never hang error recovery.
            let _ = stderr_done_rx.recv_timeout(Duration::from_millis(250));
        }
        stderr_buf.lock().map(|g| g.clone()).unwrap_or_default()
    };

    // Phase 1: pre-UAC steps are bounded by `pre_uac_timeout`.
    let first = match rx.recv_timeout(pre_uac_timeout) {
        Ok(msg) => msg,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            let _ = reap(child, true);
            let err_out = collect_stderr();
            let base = "the update timed out before the administrator prompt";
            let msg = if err_out.is_empty() {
                base.to_string()
            } else {
                format!("{base}: {err_out}")
            };
            return Err(io::Error::other(msg));
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
    };

    // Phase 2: once `"elevating"` arrives, notify UI and wait for the UAC decision without killing the helper.
    let outcome = match first {
        Ok(Some(ref l)) if l == "elevating" => {
            on_elevating();
            match rx.recv() {
                Ok(msg) => msg,
                Err(_) => Ok(None),
            }
        }
        other => other,
    };

    match outcome {
        Ok(Some(ref l)) if l == "approved" => {
            // Do not wait for child exit or stderr EOF: update-user.ps1 keeps running Setup
            // after this window closes so Setup can replace sebtype-configurator.exe.
            Ok(())
        }
        Ok(Some(ref l)) if l == "cancelled" => {
            let _ = reap(child, false);
            Err(io::Error::other(
                "not allowed: the admin prompt was cancelled",
            ))
        }
        Ok(Some(l)) => {
            let status = reap(child, false);
            let err_out = collect_stderr();
            let msg = if let Some(reason) = l.strip_prefix("error: ") {
                reason.to_string()
            } else {
                format!("the update didn't start ({l})")
            };
            let full = match (err_out.is_empty(), status) {
                (false, _) if !msg.contains(&err_out) => format!("{msg}: {err_out}"),
                (true, Some(s)) if !s.success() && !l.starts_with("error: ") => {
                    format!("{msg} (exit {})", s)
                }
                _ => msg,
            };
            Err(io::Error::other(full))
        }
        Ok(None) => {
            let status = reap(child, false);
            let err_out = collect_stderr();
            let msg = if !err_out.is_empty() {
                format!("the update didn't start: {err_out}")
            } else if let Some(s) = status {
                format!("the update didn't start ({s})")
            } else {
                "the update didn't start".to_string()
            };
            Err(io::Error::other(msg))
        }
        Err(e) => {
            let _ = reap(child, true);
            let err_out = collect_stderr();
            if err_out.is_empty() {
                Err(e)
            } else {
                Err(io::Error::other(format!("{e}: {err_out}")))
            }
        }
    }
}

/// The schedule's daily check (`--check-updates`).
pub fn scheduled() -> Result<(), String> {
    notify_once(load, save, check_and_save, |v, shown| {
        let summary = crate::tr("SebType {} is available").replacen("{}", v, 1);
        let body = crate::tr("You have {}. Installing it needs an administrator's approval")
            .replacen("{}", &platform::installed_version(), 1);
        platform::notify_update(&summary, &body, &crate::tr("Update…"), shown)
            .map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sebtype_client::sha256::sha256_bytes;
    use sebtype_client::update::parse_inline;

    /// Only a release on 127.0.0.1 (the tests' builds), however the address is written.
    #[test]
    fn a_test_release_is_only_on_this_pc() {
        assert_eq!(
            local("http://127.0.0.1:8123/latest.json"),
            Some((
                "http://127.0.0.1:8123/latest.json".into(),
                "http://127.0.0.1:8123/".into()
            ))
        );
        for url in [
            "http://127.0.0.1:8123@attacker.example/latest.json",
            "http://127.0.0.1:8123:@attacker.example/latest.json",
            "http://user@127.0.0.1:8123/latest.json",
            "http://127.0.0.1:8123?@attacker.example/latest.json",
            "http://127.0.0.1:8123#@attacker.example/latest.json",
            "http://127.0.0.1:8123\\@attacker.example/latest.json",
            "http://127.0.0.1.attacker.example:8123/latest.json",
            "http://127.0.0.1:/latest.json",
            "http://127.0.0.1:8123",
            "https://attacker.example/latest.json",
        ] {
            assert_eq!(local(url), None, "{url}");
        }
    }

    const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
    static UPDATE_URL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A file that isn't whole, isn't the release's or doesn't come from its address is never kept.
    #[test]
    fn a_download_is_whole_and_from_the_release() {
        use std::io::{Read, Write};
        let _guard = UPDATE_URL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/update-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in server.incoming() {
                let mut s = s.unwrap();
                let mut req = [0; 1024];
                let _ = s.read(&mut req);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                );
            }
        });
        std::env::set_var(
            "SEBTYPE_UPDATE_URL",
            format!("http://127.0.0.1:{port}/latest.json"),
        );
        let at = |size, url: String, sha: &str| Asset {
            name: "SebType-setup-0.2.0.exe".into(),
            size,
            browser_download_url: url,
            digest: Some(format!("sha256:{sha}")),
        };
        let here = format!("http://127.0.0.1:{port}/SebType-setup-0.2.0.exe");
        let got = download_with_progress(&[at(5, here.clone(), HELLO)], &dir, |_, _| {}).unwrap();
        assert_eq!(fs::read(&got[0].0).unwrap(), b"hello");
        assert_eq!(got[0].1, HELLO);
        fs::remove_file(&got[0].0).unwrap();
        assert!(
            download_with_progress(&[at(6, here.clone(), HELLO)], &dir, |_, _| {})
                .unwrap_err()
                .contains("5 bytes, not 6")
        );
        let other = "0".repeat(64);
        assert!(
            download_with_progress(&[at(5, here.clone(), &other)], &dir, |_, _| {})
                .unwrap_err()
                .contains("SHA-256 isn't the release's")
        );
        let mut none = at(5, here, HELLO);
        none.digest = None;
        assert!(download_with_progress(&[none], &dir, |_, _| {})
            .unwrap_err()
            .contains("no SHA-256"));
        assert!(download_with_progress(
            &[at(
                5,
                "https://example.com/SebType-setup-0.2.0.exe".into(),
                HELLO
            )],
            &dir,
            |_, _| {}
        )
        .is_err());
        assert!(fs::read_dir(&dir).unwrap().next().is_none(), "nothing kept");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn to_ui_notes_preserves_bold_and_strips_backticks_safely() {
        let md = "\
### New
- **Automatic updates.** Checks GitHub once a day.
* Plain bullet without bold.
- Words like `睡醒` and **`--update`** render without raw backticks.
<b>Raw HTML</b> and `<i>html in code</i>` stay safe.
";
        let notes = to_ui_notes(md);
        assert_eq!(notes.len(), 5);
        assert_eq!(notes[0], sebtype_ui::model::NoteLine::Heading("New".into()));
        if let sebtype_ui::model::NoteLine::Bullet(spans) = &notes[1] {
            assert!(spans
                .iter()
                .any(|s| s.bold && s.text.contains("Automatic updates.")));
        } else {
            panic!("expected bullet at index 1");
        }
        if let sebtype_ui::model::NoteLine::Bullet(spans) = &notes[3] {
            let plain: String = spans.iter().map(|s| s.text.as_str()).collect();
            assert!(!plain.contains('`'));
            assert!(plain.contains("睡醒"));
            assert!(spans.iter().any(|s| s.bold && s.text == "--update"));
        } else {
            panic!("expected bullet at index 3");
        }
        let adjacent = parse_inline("**foo`bar`**");
        let plain: String = adjacent.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(plain, "foobar");
        assert!(adjacent.iter().all(|s| s.bold));
    }

    #[test]
    fn download_with_progress_reports_monotonic_bytes_and_verifies_sha() {
        use std::io::{Read, Write};
        let _guard = UPDATE_URL_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let payload = vec![b'x'; 256 * 1024];
        let sha = sha256_bytes(&payload);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/update-progress-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let body = payload.clone();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = server.accept() {
                let mut req = [0; 1024];
                let _ = s.read(&mut req);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(header.as_bytes());
                for chunk in body.chunks(32 * 1024) {
                    let _ = s.write_all(chunk);
                    let _ = s.flush();
                }
            }
        });
        std::env::set_var(
            "SEBTYPE_UPDATE_URL",
            format!("http://127.0.0.1:{port}/latest.json"),
        );

        let a = Asset {
            name: "SebType-setup-0.4.1-linux-x86_64.sh".into(),
            size: payload.len() as u64,
            browser_download_url: format!(
                "http://127.0.0.1:{port}/SebType-setup-0.4.1-linux-x86_64.sh"
            ),
            digest: Some(format!("sha256:{sha}")),
        };
        let mut events = Vec::new();
        let got = download_with_progress(&[a], &dir, |done, total| {
            events.push((done, total));
        })
        .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(fs::read(&got[0].0).unwrap().len(), payload.len());
        assert_eq!(events.first(), Some(&(0, payload.len() as u64)));
        assert_eq!(
            events.last(),
            Some(&(payload.len() as u64, payload.len() as u64))
        );
        assert!(
            events
                .windows(2)
                .all(|w| w[0].0 <= w[1].0 && w[0].1 == w[1].1),
            "progress must be monotonic: {events:?}"
        );
        assert!(
            events.len() >= 3,
            "expected intermediate progress updates: {events:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn await_approval_handles_approved_cancelled_stderr_and_timeout() {
        let spawn = |script: &str| {
            Command::new("sh")
                .args(["-c", script])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        };

        let mut ok_child = spawn("printf 'approved\\n'; sleep 5");
        let t0 = Instant::now();
        let mut elevated = 0;
        await_approval(&mut ok_child, Duration::from_secs(3), || elevated += 1).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(elevated, 0);
        let _ = ok_child.kill();
        let _ = ok_child.wait();

        let mut uac_child =
            spawn("printf 'elevating\\n'; sleep 0.35; printf 'approved\\n'; sleep 5");
        let mut elevated = 0;
        await_approval(&mut uac_child, Duration::from_millis(150), || elevated += 1).unwrap();
        assert_eq!(elevated, 1);
        let _ = uac_child.kill();
        let _ = uac_child.wait();

        let mut cancel_child = spawn("printf 'elevating\\ncancelled\\n'; exit 2");
        let mut elevated = 0;
        let e = await_approval(&mut cancel_child, Duration::from_secs(3), || elevated += 1)
            .unwrap_err();
        assert_eq!(elevated, 1);
        assert!(e.to_string().contains("cancelled"), "{e}");

        let mut err_child = spawn("printf 'powershell parse boom\\n' >&2; exit 1");
        let e = await_approval(&mut err_child, Duration::from_secs(3), || {}).unwrap_err();
        assert!(e.to_string().contains("powershell parse boom"), "{e}");

        let mut hung_child = spawn("printf 'stuck in pre-uac\\n' >&2; sleep 30");
        let mut elevated = 0;
        let e = await_approval(&mut hung_child, Duration::from_millis(200), || {
            elevated += 1
        })
        .unwrap_err();
        assert_eq!(elevated, 0);
        assert!(e.to_string().contains("timed out"), "{e}");
        assert!(e.to_string().contains("stuck in pre-uac"), "{e}");
    }

    #[test]
    fn http_head_skips_interim_responses_and_resolves_redirects() {
        let mut cursor = io::Cursor::new(
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 302 Found\r\nLocation: /assets/setup.exe\r\n\r\nX-Trailer: ignored\r\n",
        );
        let head = read_http_head(&mut cursor).unwrap();
        assert_eq!(head.status, 302);
        assert_eq!(head.location.as_deref(), Some("/assets/setup.exe"));

        assert_eq!(
            resolve_redirect_url(
                "https://github.com/S-Sebb/SebType/releases/download/v0.6.4/a.exe",
                "https://release-assets.githubusercontent.com/blob?sig=1",
                RedirectPolicy::HttpsOnly
            )
            .unwrap(),
            "https://release-assets.githubusercontent.com/blob?sig=1"
        );
        assert_eq!(
            resolve_redirect_url(
                "https://github.com/a/b",
                "/c/d?x=1#frag",
                RedirectPolicy::HttpsOnly
            )
            .unwrap(),
            "https://github.com/c/d?x=1"
        );
        assert_eq!(
            resolve_redirect_url(
                "https://github.com/a/b?old=1",
                "?sig=2",
                RedirectPolicy::HttpsOnly
            )
            .unwrap(),
            "https://github.com/a/b?sig=2"
        );
        assert_eq!(
            resolve_redirect_url(
                "https://github.com/a/b",
                "?sig=2",
                RedirectPolicy::HttpsOnly
            )
            .unwrap(),
            "https://github.com/a/b?sig=2"
        );
        assert_eq!(
            resolve_redirect_url(
                "https://github.com/a/b",
                "/r?u=https://x",
                RedirectPolicy::HttpsOnly
            )
            .unwrap(),
            "https://github.com/r?u=https://x"
        );
        assert_eq!(
            resolve_redirect_url(
                "https://github.com/a/b",
                "//objects.githubusercontent.com/x",
                RedirectPolicy::HttpsOnly
            )
            .unwrap(),
            "https://objects.githubusercontent.com/x"
        );
        assert_eq!(
            resolve_redirect_url("https://github.com/a/b", "c.bin", RedirectPolicy::HttpsOnly)
                .unwrap(),
            "https://github.com/a/c.bin"
        );
        assert!(resolve_redirect_url(
            "https://github.com/a/b",
            "http://objects.githubusercontent.com/x",
            RedirectPolicy::HttpsOnly
        )
        .is_err());
        assert!(resolve_redirect_url(
            "https://github.com/a/b",
            "file:///etc/passwd",
            RedirectPolicy::HttpsOnly
        )
        .is_err());
        assert_eq!(
            resolve_redirect_url(
                "http://127.0.0.1:8123/latest.json",
                "http://127.0.0.1:8124/asset.bin",
                RedirectPolicy::LocalLoopbackOnly
            )
            .unwrap(),
            "http://127.0.0.1:8124/asset.bin"
        );
        assert!(resolve_redirect_url(
            "http://127.0.0.1:8123/latest.json",
            "http://attacker.example/asset.bin",
            RedirectPolicy::LocalLoopbackOnly
        )
        .is_err());
        assert!(resolve_redirect_url(
            "http://127.0.0.1:8123/latest.json",
            "https://attacker.example/asset.bin",
            RedirectPolicy::LocalLoopbackOnly
        )
        .is_err());
    }

    #[test]
    fn chunked_response_with_http_trailers_keeps_body_clean() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = server.accept() {
                let mut req = [0u8; 1024];
                let _ = s.read(&mut req);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Test\r\nConnection: close\r\n\r\n\
                      5\r\nhello\r\n0\r\nX-Test: ok\r\n\r\n",
                );
            }
        });
        let mut body = Vec::new();
        fetch_with_redirects(
            &format!("http://127.0.0.1:{port}/chunked"),
            5,
            &[],
            RedirectPolicy::LocalLoopbackOnly,
            |_| crate::proxy::ProxyDecision::Direct,
            |reader| {
                reader.read_to_end(&mut body).map_err(HopBodyError::Io)?;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(body, b"hello");
    }

    #[test]
    fn redirects_reevaluate_proxy_and_bypass_per_hop() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_port = origin.local_addr().unwrap().port();
        let origin_hits = Arc::new(AtomicUsize::new(0));
        let origin_hits_bg = origin_hits.clone();
        std::thread::spawn(move || {
            for stream in origin.incoming().take(2) {
                let mut s = stream.unwrap();
                let mut req = [0u8; 2048];
                let n = s.read(&mut req).unwrap_or(0);
                let text = String::from_utf8_lossy(&req[..n]);
                origin_hits_bg.fetch_add(1, Ordering::SeqCst);
                if text.starts_with("GET /redirect-to-proxied ") {
                    let _ = s.write_all(
                        b"HTTP/1.1 302 Found\r\nLocation: http://sebtype-hop2.invalid/payload\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                } else if text.starts_with("GET /direct-payload ") {
                    let _ = s.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\nfrom-direct",
                    );
                }
            }
        });

        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_port = proxy.local_addr().unwrap().port();
        let proxy_hits = Arc::new(AtomicUsize::new(0));
        let proxy_hits_bg = proxy_hits.clone();
        std::thread::spawn(move || {
            for stream in proxy.incoming().take(2) {
                let mut s = stream.unwrap();
                let mut req = [0u8; 2048];
                let n = s.read(&mut req).unwrap_or(0);
                let text = String::from_utf8_lossy(&req[..n]);
                proxy_hits_bg.fetch_add(1, Ordering::SeqCst);
                if text.starts_with("GET http://sebtype-hop2.invalid/payload ") {
                    let _ = s.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nfrom-proxy",
                    );
                } else if text.starts_with("GET http://sebtype-hop1.invalid/start ") {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{origin_port}/direct-payload\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });

        let resolver = |url: &str| {
            let target = crate::proxy::parse_url_target(url).unwrap();
            if target.host == "127.0.0.1" {
                crate::proxy::ProxyDecision::Direct
            } else {
                crate::proxy::ProxyDecision::UseSystem(crate::proxy::ResolvedProxy {
                    proxy_url: Some(format!("http://127.0.0.1:{proxy_port}")),
                    no_proxy: None,
                })
            }
        };

        let mut body1 = Vec::new();
        fetch_with_redirects(
            &format!("http://127.0.0.1:{origin_port}/redirect-to-proxied"),
            5,
            &[],
            RedirectPolicy::AnyHttpForUnitTest,
            resolver,
            |reader| {
                reader.read_to_end(&mut body1).map_err(HopBodyError::Io)?;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(body1, b"from-proxy");

        let mut body2 = Vec::new();
        fetch_with_redirects(
            "http://sebtype-hop1.invalid/start",
            5,
            &[],
            RedirectPolicy::AnyHttpForUnitTest,
            resolver,
            |reader| {
                reader.read_to_end(&mut body2).map_err(HopBodyError::Io)?;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(body2, b"from-direct");

        assert_eq!(origin_hits.load(Ordering::SeqCst), 2);
        assert_eq!(proxy_hits.load(Ordering::SeqCst), 2);
    }
}
