//! Updates (#422): the latest GitHub release against the installed version, once a day from the setup's
//! schedule (`--check-updates`: a systemd user timer on Linux, a Task Scheduler task on Windows) and
//! from the About page's Check now. A newer release shows a notification once; installing it is the
//! person's click (the About page's Update…) and the system's admin prompt. The state is update.json in
//! SebType's folder: the switch, and the last check's outcome.

use crate::platform;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const API: &str = "https://api.github.com/repos/S-Sebb/SebType/releases/latest";
const DOWNLOADS: &str = "https://github.com/S-Sebb/SebType/releases/download/";

/// The installed version: SebType's one version (VERSION, #420), built in.
pub const BUILT: &str = env!("SEBTYPE_VERSION");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Update {
    /// The Configurator's "Check for updates automatically".
    pub auto: bool,
    /// When the last check went through, in seconds since 1970.
    pub checked: i64,
    /// The newer release it found ("" when none was newer).
    pub latest: String,
    /// The release notes (GitHub release body) of `latest` ("" when none).
    pub notes: String,
    /// The release the daily check has notified: each one is offered once.
    pub notified: String,
}
impl Default for Update {
    fn default() -> Self {
        Self {
            auto: true,
            checked: 0,
            latest: String::new(),
            notes: String::new(),
            notified: String::new(),
        }
    }
}

fn file() -> PathBuf {
    platform::sebtype_dir().join("update.json")
}
pub fn load() -> Update {
    fs::read_to_string(file())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}
pub fn save(u: &Update) -> std::io::Result<()> {
    crate::write_file(&file(), serde_json::to_string_pretty(u)?).map(|_| ())
}

pub type Version = (u64, u64, u64);

/// A release tag's version: `v` and plain MAJOR.MINOR.PATCH only. The tags from before SebType's own
/// numbers (`v0.1.30-sebtype.N`, FUTO's) and pre-releases are none.
pub fn parse(tag: &str) -> Option<Version> {
    let mut n = tag.strip_prefix('v').unwrap_or(tag).split('.').map(|p| {
        (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    });
    let v = (n.next()??, n.next()??, n.next()??);
    n.next().is_none().then_some(v)
}

/// The release's version when it is newer than the installed one.
pub fn newer(installed: &str, tag: &str) -> Option<String> {
    let v = parse(tag)?;
    (parse(installed).is_none_or(|i| v > i)).then(|| format!("{}.{}.{}", v.0, v.1, v.2))
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub browser_download_url: String,
    /// GitHub's checksum of the file, "sha256:<hex>".
    #[serde(default)]
    pub digest: Option<String>,
}
#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

/// A newer release found on GitHub, with the files this PC installs and its release notes.
#[derive(Clone, Debug, PartialEq)]
pub struct Available {
    pub version: String,
    pub assets: Vec<Asset>,
    pub notes: String,
}

/// One styled run inside a release-notes line (#428, #764).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteSpan {
    pub text: String,
    pub bold: bool,
    pub code: bool,
}

/// One block of a GitHub release's body, parsed without HTML (#428).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteLine {
    Heading(String),
    Bullet(Vec<NoteSpan>),
    Text(Vec<NoteSpan>),
}

/// Parses GitHub release notes markdown into headings (`#`/`##`/`###`), bullets (`- `/` * `),
/// and plain lines with inline `**bold**` and `` `code` `` spans. Untrusted HTML or other markdown stays plain text.
pub fn parse_notes(markdown: &str) -> Vec<NoteLine> {
    let mut out = Vec::new();
    for raw in markdown.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("### ")
            .or_else(|| line.strip_prefix("## "))
            .or_else(|| line.strip_prefix("# "))
        {
            let text = rest.trim();
            if !text.is_empty() {
                out.push(NoteLine::Heading(text.to_string()));
            }
        } else if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            let text = rest.trim();
            if !text.is_empty() {
                out.push(NoteLine::Bullet(parse_inline(text)));
            }
        } else {
            out.push(NoteLine::Text(parse_inline(line)));
        }
    }
    out
}

fn push_span(spans: &mut Vec<NoteSpan>, text: &str, bold: bool, code: bool) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.bold == bold && last.code == code {
            last.text.push_str(text);
            return;
        }
    }
    spans.push(NoteSpan {
        text: text.to_string(),
        bold,
        code,
    });
}

fn parse_inline_code(text: &str, bold: bool, spans: &mut Vec<NoteSpan>) {
    let mut i = 0;
    let mut plain_start = 0;
    while i < text.len() {
        let Some(open_rel) = text[i..].find('`') else {
            break;
        };
        let open = i + open_rel;
        let Some(close_rel) = text[open + 1..].find('`') else {
            break;
        };
        let close = open + 1 + close_rel;
        if close == open + 1 {
            i = close + 1;
            continue;
        }
        push_span(spans, &text[plain_start..open], bold, false);
        push_span(spans, &text[open + 1..close], bold, true);
        i = close + 1;
        plain_start = i;
    }
    if plain_start < text.len() {
        push_span(spans, &text[plain_start..], bold, false);
    }
}

/// Finds the matching `**` for an opening `**` at `start`, skipping over matched `` `...` `` spans.
fn find_bold_close(text: &str, mut i: usize) -> Option<usize> {
    while i < text.len() {
        let next_bold = text[i..].find("**").map(|p| i + p);
        let next_code = text[i..].find('`').map(|p| i + p);
        match (next_bold, next_code) {
            (Some(b), Some(c)) if c < b => {
                if let Some(end_rel) = text[c + 1..].find('`') {
                    i = c + 1 + end_rel + 1;
                } else {
                    return Some(b);
                }
            }
            (Some(b), _) => return Some(b),
            (None, _) => return None,
        }
    }
    None
}

pub fn parse_inline(text: &str) -> Vec<NoteSpan> {
    let mut spans = Vec::new();
    let mut i = 0;
    let mut plain_start = 0;
    while i < text.len() {
        let next_bold = text[i..].find("**").map(|p| i + p);
        let next_code = text[i..].find('`').map(|p| i + p);
        let pick_code = match (next_bold, next_code) {
            (None, None) => break,
            (Some(b), Some(c)) => c < b,
            (None, Some(_)) => true,
            (Some(_), None) => false,
        };
        if pick_code {
            let c = next_code.unwrap();
            let Some(close_rel) = text[c + 1..].find('`') else {
                i = c + 1;
                continue;
            };
            let close = c + 1 + close_rel;
            if close == c + 1 {
                i = close + 1;
                continue;
            }
            push_span(&mut spans, &text[plain_start..c], false, false);
            push_span(&mut spans, &text[c + 1..close], false, true);
            i = close + 1;
            plain_start = i;
        } else {
            let b = next_bold.unwrap();
            let Some(close) = find_bold_close(text, b + 2) else {
                i = b + 2;
                continue;
            };
            if close == b + 2 {
                i = close + 2;
                continue;
            }
            push_span(&mut spans, &text[plain_start..b], false, false);
            parse_inline_code(&text[b + 2..close], true, &mut spans);
            i = close + 2;
            plain_start = i;
        }
    }
    if plain_start < text.len() {
        push_span(&mut spans, &text[plain_start..], false, false);
    }
    spans
}

fn escape_markdown(text: &str, out: &mut String) {
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
}

/// Converts parsed inline bold and code spans to Slint StyledText without interpreting raw HTML or
/// other markdown. Inline code spans have their backticks stripped and render in the normal body
/// font (preserving bold inside `**...**`) so CJK glyphs like `睡醒` aren't shrunk into a smaller
/// fallback monospace font (#764).
pub fn spans_to_styled_text(spans: &[NoteSpan]) -> slint::StyledText {
    let mut md = String::new();
    let mut i = 0;
    while i < spans.len() {
        let bold = spans[i].bold;
        let mut run = String::new();
        while i < spans.len() && spans[i].bold == bold {
            run.push_str(&spans[i].text);
            i += 1;
        }
        if bold {
            let trimmed = run.trim();
            if trimmed.is_empty() {
                escape_markdown(&run, &mut md);
            } else {
                let start = run.find(trimmed).unwrap();
                let end = start + trimmed.len();
                md.push_str(&run[..start]);
                md.push_str("**");
                escape_markdown(trimmed, &mut md);
                md.push_str("**");
                md.push_str(&run[end..]);
            }
        } else {
            escape_markdown(&run, &mut md);
        }
    }
    slint::StyledText::from_markdown(&md).unwrap_or_else(|_| {
        let plain: String = spans.iter().map(|s| s.text.as_str()).collect();
        slint::StyledText::from_plain_text(&plain)
    })
}

/// The asset's SHA-256 from the release, which the install is bound to: an asset without one isn't
/// installed.
pub fn sha256(a: &Asset) -> Result<String, String> {
    a.digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| format!("{}: the release gives no SHA-256", a.name))
}

/// Pure-Rust FIPS 180-4 SHA-256 hasher (zero external dependencies).
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const H0: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: Self::H0,
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (slot, chunk) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for (&ki, &wi) in Self::K.iter().zip(&w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                Self::compress(&mut self.state, &self.buf);
                self.buf_len = 0;
            }
        }
        let (chunks, rem) = data.as_chunks::<64>();
        for block in chunks {
            Self::compress(&mut self.state, block);
        }
        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bits = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            Self::compress(&mut self.state, &self.buf);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
        Self::compress(&mut self.state, &self.buf);
        let mut hex = String::with_capacity(64);
        for word in self.state {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{word:08x}");
        }
        hex
    }
}

impl std::io::Write for Sha256 {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn sha256_bytes(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize_hex()
}

pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut h = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut h)?;
    Ok(h.finalize_hex())
}

/// What this PC installs from a release of `version`, or nothing when the release lacks it.
/// Windows: SebType-setup-<version>.exe. Linux: SebType-setup-<version>-linux-<arch>.sh (#427).
pub fn wanted(assets: &[Asset], version: &str, windows: bool, arch: &str) -> Vec<Asset> {
    let name = if windows {
        format!("SebType-setup-{version}.exe")
    } else {
        format!("SebType-setup-{version}-linux-{arch}.sh")
    };
    assets
        .iter()
        .filter(|a| !a.name.contains(['/', '\\']) && !a.name.starts_with('.'))
        .find(|a| a.name == name)
        .cloned()
        .into_iter()
        .collect()
}

/// A test's release served on this PC: http://127.0.0.1:<port>/<path>, nothing else (no other host, no
/// user part). Its assets then come from the same server.
#[cfg(any(test, feature = "update-test"))]
fn local(url: &str) -> Option<(String, String)> {
    let (authority, _) = url.strip_prefix("http://")?.split_once('/')?;
    let port = authority.strip_prefix("127.0.0.1:")?;
    (!port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit()))
        .then(|| (url.to_string(), format!("http://127.0.0.1:{port}/")))
}

/// Where releases come from: GitHub. Only the tests' builds (the update-test feature, pc/configurator/
/// build.sh) take SEBTYPE_UPDATE_URL, a release served on this PC.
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

fn latest_release() -> Result<Vec<u8>, String> {
    let (api, _) = source();
    let policy = redirect_policy_for(&api);
    let mut body = Vec::new();
    fetch_with_redirects(
        &api,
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

fn parse_release(
    json: &[u8],
    installed: &str,
    windows: bool,
    arch: &str,
) -> Result<Option<Available>, String> {
    let r: Release = serde_json::from_slice(json).map_err(|e| format!("GitHub's answer: {e}"))?;
    let Some(version) = newer(installed, &r.tag_name) else {
        return Ok(None);
    };
    let assets = wanted(&r.assets, &version, windows, arch);
    let notes = r.body.as_deref().map(str::trim).unwrap_or("").to_string();
    Ok((!assets.is_empty()).then_some(Available {
        version,
        assets,
        notes,
    }))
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
pub fn private_dir() -> std::io::Result<PathBuf> {
    let parent = platform::updates_dir();
    fs::create_dir_all(&parent)?;
    for old in fs::read_dir(&parent)?.flatten() {
        if old.file_name().to_string_lossy().starts_with("update-") {
            let _ = fs::remove_dir_all(old.path());
        }
    }
    let mut b = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let dir = parent.join(format!("update-{}-{nanos}", std::process::id()));
    b.create(&dir)?; // a new one: fails when it exists
    Ok(dir)
}

/// A downloaded file and the SHA-256 it was checked against, which the install checks again.
pub type Download = (PathBuf, String);

/// Formats live download progress as `(fraction 0.0..=1.0, "42% · 32.1 / 76.4 MB")` (#766).
pub fn format_download_progress(downloaded: u64, total: u64) -> (f32, String) {
    if total == 0 {
        return (0.0, String::new());
    }
    let clamped = downloaded.min(total);
    let frac = (clamped as f64 / total as f64).clamp(0.0, 1.0) as f32;
    let pct = (clamped.saturating_mul(100) / total).min(100);
    let mb = |b: u64| b as f64 / 1_048_576.0;
    (
        frac,
        format!("{pct}% · {:.1} / {:.1} MB", mb(clamped), mb(total)),
    )
}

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

/// Minimum seconds between automatic background update refreshes when opening the About page (#765).
pub const AUTO_REFRESH_SECS: i64 = 60;

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Whether opening About should trigger a silent background check against GitHub (#765).
pub fn should_auto_refresh(u: &Update, current_time: i64) -> bool {
    u.auto
        && (u.checked <= 0
            || current_time < u.checked
            || current_time - u.checked >= AUTO_REFRESH_SECS)
}

/// Applies a fresh GitHub check result to cached `Update` metadata in place (#765).
pub fn apply_check(u: &mut Update, found: Option<&Available>, checked: i64) {
    u.checked = checked;
    match found {
        Some(a) => {
            u.latest = a.version.clone();
            u.notes = a.notes.clone();
        }
        None => {
            u.latest.clear();
            u.notes.clear();
        }
    }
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

/// Nothing while the switch is off, also when it was turned off during the check; a newer release is
/// notified once: kept as notified when the notification is shown (`shown`), so one that failed is
/// tried again the next day.
fn notify_once(
    load: impl Fn() -> Update,
    save: impl Fn(&Update) -> std::io::Result<()>,
    check: impl FnOnce() -> Result<Option<String>, String>,
    notify: impl FnOnce(&str, &mut dyn FnMut()) -> Result<(), String>,
) -> Result<(), String> {
    if !load().auto {
        return Ok(());
    }
    let Some(v) = check()? else {
        return Ok(());
    };
    let u = load();
    if !u.auto || u.notified == v {
        return Ok(());
    }
    let mut saved = Ok(());
    notify(&v, &mut || {
        let mut u = load();
        u.notified = v.clone();
        saved = save(&u).map_err(|e| e.to_string());
    })?;
    saved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_plain_version_is_offered() {
        assert_eq!(newer("0.1.0", "v0.2.0").as_deref(), Some("0.2.0"));
        assert_eq!(newer("0.1.9", "v0.1.10").as_deref(), Some("0.1.10"));
        assert_eq!(newer("0.1.0", "v0.1.0"), None);
        assert_eq!(newer("0.2.0", "v0.1.5"), None);
    }

    /// The tags from before SebType's own numbers (#420) are never newer than 0.1.0, nor are pre-releases.
    #[test]
    fn old_sebtype_tags_and_prereleases_are_skipped() {
        assert_eq!(parse("v0.1.30-sebtype.208"), None);
        assert_eq!(newer("0.1.0", "v0.1.30-sebtype.208"), None);
        assert_eq!(newer("0.1.0", "v0.2.0-rc.1"), None);
        assert_eq!(newer("0.1.0", "v0.2"), None);
        assert_eq!(newer("0.1.0", "v0.2.0.1"), None);
        assert_eq!(newer("0.1.0", "v0.+2.0"), None);
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.into(),
            size: 1,
            browser_download_url: format!("{DOWNLOADS}v0.2.0/{name}"),
            digest: None,
        }
    }
    fn names(a: Vec<Asset>) -> Vec<String> {
        a.into_iter().map(|a| a.name).collect()
    }

    #[test]
    fn each_system_takes_its_own_files() {
        let all: Vec<Asset> = [
            "SebType-0.2.0-arm64-v8a.apk",
            "SebType-setup-0.2.0.exe",
            "SebType-setup-0.2.0-linux-x86_64.sh",
        ]
        .map(asset)
        .into();
        assert_eq!(
            names(wanted(&all, "0.2.0", true, "x86_64")),
            ["SebType-setup-0.2.0.exe"]
        );
        assert_eq!(
            names(wanted(&all, "0.2.0", false, "x86_64")),
            ["SebType-setup-0.2.0-linux-x86_64.sh"]
        );
        assert_eq!(
            names(wanted(&all, "0.2.0", false, "aarch64")),
            Vec::<String>::new(),
            "no Linux installer of that arch"
        );
        // Another version's setup, or a release without this system's installer, installs nothing.
        assert!(wanted(&all, "0.3.0", true, "x86_64").is_empty());
        assert!(wanted(&all, "0.3.0", false, "x86_64").is_empty());
        assert!(wanted(&all[..2], "0.2.0", false, "x86_64").is_empty());
    }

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

    #[test]
    fn the_release_gives_each_file_a_sha256() {
        let mut a = asset("SebType-setup-0.2.0.exe");
        assert!(sha256(&a).is_err(), "no digest");
        a.digest = Some(format!("sha256:{}", "AB".repeat(32)));
        assert_eq!(sha256(&a).unwrap(), "ab".repeat(32));
        for d in [
            "md5:00",
            "sha256:abc",
            &format!("sha512:{}", "a".repeat(64)),
        ] {
            a.digest = Some(d.into());
            assert!(sha256(&a).is_err(), "{d}");
        }
    }

    const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
    static UPDATE_URL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A file that isn't whole, isn't the release's or doesn't come from its address is never kept.
    #[test]
    fn a_download_is_whole_and_from_the_release() {
        use std::io::{Read, Write};
        let _guard = UPDATE_URL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("target/test-tmp/update-{}", std::process::id()));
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

    /// The daily check's notification: once per release, kept as notified only once it was shown, and
    /// none when the switch went off while the check ran.
    #[test]
    fn a_release_is_notified_once_it_was_shown() {
        use std::cell::{Cell, RefCell};
        let state = RefCell::new(Update::default());
        let loads = Cell::new(0);
        let load = || {
            loads.set(loads.get() + 1);
            state.borrow().clone()
        };
        let save = |u: &Update| {
            *state.borrow_mut() = u.clone();
            Ok(())
        };
        let found = || Ok(Some("0.2.0".to_string()));
        let shown = Cell::new(0);
        // the notification fails: not notified, so it comes again
        let failed = notify_once(load, save, found, |_, _| {
            Err("no notification server".into())
        });
        assert!(failed.is_err());
        assert_eq!(state.borrow().notified, "");
        // shown, then the click is awaited: notified once it is shown
        notify_once(load, save, found, |v, done| {
            assert_eq!(v, "0.2.0");
            done();
            shown.set(shown.get() + 1);
            assert_eq!(state.borrow().notified, "0.2.0");
            Ok(())
        })
        .unwrap();
        notify_once(load, save, found, |_, _| panic!("notified twice")).unwrap();
        assert_eq!(shown.get(), 1);
        // the switch turned off while the check ran: nothing shown
        state.borrow_mut().notified.clear();
        let before = loads.get();
        let off_after = || {
            loads.set(loads.get() + 1);
            let mut u = state.borrow().clone();
            u.auto = loads.get() == before + 1;
            u
        };
        notify_once(off_after, save, found, |_, _| {
            panic!("notified with the switch off")
        })
        .unwrap();
        // and off before it: not even checked
        state.borrow_mut().auto = false;
        notify_once(
            load,
            save,
            || panic!("checked with the switch off"),
            |_, _| Ok(()),
        )
        .unwrap();
    }

    #[test]
    fn release_parses_body_and_old_cached_state_defaults_notes() {
        let with_body = serde_json::json!({
            "tag_name": "v0.2.0",
            "body": "\n  ### New\n- **Updates.** Checks daily.\n  ",
            "assets": [{
                "name": "SebType-setup-0.2.0-linux-x86_64.sh",
                "size": 1,
                "browser_download_url": format!("{DOWNLOADS}v0.2.0/SebType-setup-0.2.0-linux-x86_64.sh")
            }]
        });
        let avail = parse_release(
            &serde_json::to_vec(&with_body).unwrap(),
            "0.1.0",
            false,
            "x86_64",
        )
        .unwrap()
        .unwrap();
        assert_eq!(avail.version, "0.2.0");
        assert_eq!(avail.notes, "### New\n- **Updates.** Checks daily.");

        // Missing, null, and whitespace-only bodies all yield empty notes.
        for body in [None, Some(serde_json::Value::Null), Some("  \n\t ".into())] {
            let mut obj = with_body.clone();
            match body {
                None => {
                    obj.as_object_mut().unwrap().remove("body");
                }
                Some(v) => {
                    obj["body"] = v;
                }
            }
            let avail = parse_release(&serde_json::to_vec(&obj).unwrap(), "0.1.0", false, "x86_64")
                .unwrap()
                .unwrap();
            assert_eq!(avail.notes, "");
        }

        // Older cached update.json lacking `notes` deserializes cleanly.
        let old: Update =
            serde_json::from_str(r#"{"auto":true,"checked":123,"latest":"0.2.0","notified":""}"#)
                .unwrap();
        assert_eq!(old.latest, "0.2.0");
        assert_eq!(old.notes, "");
    }

    #[test]
    fn parse_notes_handles_headings_bullets_bold_code_and_edge_cases() {
        let span = |text: &str, bold: bool, code: bool| NoteSpan {
            text: text.into(),
            bold,
            code,
        };
        let md = "\
### New
- **Automatic updates.** Checks GitHub once a day.
* Plain bullet without bold.

## Improved
- Faster **startup** and **prediction** on launch.
- Words like `睡醒` and **`--update`** render without raw backticks.
- Keeps `a **not bold** b` literal inside code.

# Fixed
- Keeps **unclosed bold as plain text.
- Keeps `unclosed code as plain text.
- Ignores **** and `` empty markers.
<b>Raw HTML</b> and `<i>html in code</i>` stay safe.
";
        assert_eq!(
            parse_notes(md),
            vec![
                NoteLine::Heading("New".into()),
                NoteLine::Bullet(vec![
                    span("Automatic updates.", true, false),
                    span(" Checks GitHub once a day.", false, false),
                ]),
                NoteLine::Bullet(vec![span("Plain bullet without bold.", false, false)]),
                NoteLine::Heading("Improved".into()),
                NoteLine::Bullet(vec![
                    span("Faster ", false, false),
                    span("startup", true, false),
                    span(" and ", false, false),
                    span("prediction", true, false),
                    span(" on launch.", false, false),
                ]),
                NoteLine::Bullet(vec![
                    span("Words like ", false, false),
                    span("睡醒", false, true),
                    span(" and ", false, false),
                    span("--update", true, true),
                    span(" render without raw backticks.", false, false),
                ]),
                NoteLine::Bullet(vec![
                    span("Keeps ", false, false),
                    span("a **not bold** b", false, true),
                    span(" literal inside code.", false, false),
                ]),
                NoteLine::Heading("Fixed".into()),
                NoteLine::Bullet(vec![span(
                    "Keeps **unclosed bold as plain text.",
                    false,
                    false
                )]),
                NoteLine::Bullet(vec![span(
                    "Keeps `unclosed code as plain text.",
                    false,
                    false
                )]),
                NoteLine::Bullet(vec![span(
                    "Ignores **** and `` empty markers.",
                    false,
                    false
                )]),
                NoteLine::Text(vec![
                    span("<b>Raw HTML</b> and ", false, false),
                    span("<i>html in code</i>", false, true),
                    span(" stay safe.", false, false),
                ]),
            ]
        );

        assert_eq!(parse_notes(""), Vec::<NoteLine>::new());
        assert_eq!(parse_notes("   \n\t\n  "), Vec::<NoteLine>::new());

        // spans_to_styled_text renders code spans cleanly in body font (no backticks, no monospace shrink)
        // and converts bold spans (including bold code spans) without interpreting raw HTML.
        for line in parse_notes(md) {
            if let NoteLine::Bullet(spans) | NoteLine::Text(spans) = line {
                let plain: String = spans.iter().map(|s| s.text.as_str()).collect();
                let styled = spans_to_styled_text(&spans);
                if spans.iter().any(|s| s.bold) {
                    assert_ne!(styled, slint::StyledText::from_plain_text(&plain));
                } else {
                    assert_eq!(styled, slint::StyledText::from_plain_text(&plain));
                }
            }
        }
        // Adjacent bold + bold-code spans without spaces merge cleanly without broken `****`.
        let adjacent = parse_inline("**foo`bar`**");
        let plain: String = adjacent.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(plain, "foobar");
        assert_ne!(
            spans_to_styled_text(&adjacent),
            slint::StyledText::from_plain_text(&plain)
        );
    }

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        // Empty string
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // "abc"
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 56-byte boundary (padding spills into a second block)
        assert_eq!(
            sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // 112-byte two-block FIPS vector
        assert_eq!(
            sha256_bytes(
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
            ),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
        );
        // 1,000,000 'a's fed in irregular chunk sizes
        let mut h = Sha256::new();
        let chunk = [b'a'; 137];
        let mut left = 1_000_000usize;
        while left > 0 {
            let n = left.min(chunk.len());
            h.update(&chunk[..n]);
            left -= n;
        }
        assert_eq!(
            h.finalize_hex(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn download_with_progress_reports_monotonic_bytes_and_verifies_sha() {
        use std::io::{Read, Write};
        let _guard = UPDATE_URL_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let payload = vec![b'x'; 256 * 1024];
        let sha = sha256_bytes(&payload);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "target/test-tmp/update-progress-{}",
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

        let (frac, text) = format_download_progress(32 * 1024 * 1024, 64 * 1024 * 1024);
        assert!((frac - 0.5).abs() < 1e-6);
        assert_eq!(text, "50% · 32.0 / 64.0 MB");
        assert_eq!(format_download_progress(0, 0), (0.0, String::new()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_check_refreshes_cached_version_notes_and_auto_refresh_window() {
        let mut u = Update {
            auto: true,
            checked: 1000,
            latest: "0.4.0".into(),
            notes: "old notes".into(),
            notified: "0.4.0".into(),
        };
        assert!(!should_auto_refresh(&u, 1030));
        assert!(should_auto_refresh(&u, 1060));
        assert!(should_auto_refresh(&u, 500)); // clock moved backwards
        assert!(should_auto_refresh(&Update::default(), 1000));
        assert!(!should_auto_refresh(
            &Update {
                auto: false,
                ..u.clone()
            },
            2000
        ));

        let fresh = Available {
            version: "0.4.1".into(),
            assets: vec![],
            notes: "### Fixed\n- New notes.".into(),
        };
        apply_check(&mut u, Some(&fresh), 2000);
        assert_eq!(u.checked, 2000);
        assert_eq!(u.latest, "0.4.1");
        assert_eq!(u.notes, "### Fixed\n- New notes.");
        assert_eq!(u.notified, "0.4.0"); // preserved

        apply_check(&mut u, None, 3000);
        assert_eq!(u.checked, 3000);
        assert_eq!(u.latest, "");
        assert_eq!(u.notes, "");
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

        // Approved returns promptly even while child continues running (mirrors update-user.ps1).
        let mut ok_child = spawn("printf 'approved\\n'; sleep 5");
        let t0 = Instant::now();
        let mut elevated = 0;
        await_approval(&mut ok_child, Duration::from_secs(3), || elevated += 1).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(elevated, 0);
        let _ = ok_child.kill();
        let _ = ok_child.wait();

        // Two-phase elevating -> approved fires on_elevating once and succeeds even after pre_uac_timeout.
        let mut uac_child =
            spawn("printf 'elevating\\n'; sleep 0.35; printf 'approved\\n'; sleep 5");
        let mut elevated = 0;
        await_approval(&mut uac_child, Duration::from_millis(150), || elevated += 1).unwrap();
        assert_eq!(elevated, 1);
        let _ = uac_child.kill();
        let _ = uac_child.wait();

        // Cancelled after elevating fires on_elevating and reports the standard message.
        let mut cancel_child = spawn("printf 'elevating\\ncancelled\\n'; exit 2");
        let mut elevated = 0;
        let e = await_approval(&mut cancel_child, Duration::from_secs(3), || elevated += 1)
            .unwrap_err();
        assert_eq!(elevated, 1);
        assert!(e.to_string().contains("cancelled"), "{e}");

        // Silent EOF with stderr surfaces stderr instead of discarding it.
        let mut err_child = spawn("printf 'powershell parse boom\\n' >&2; exit 1");
        let e = await_approval(&mut err_child, Duration::from_secs(3), || {}).unwrap_err();
        assert!(e.to_string().contains("powershell parse boom"), "{e}");

        // Hung pre-UAC helper times out and kills the child instead of wedging forever.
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
        // Query-only Location preserves `/a/b` and replaces only the query string.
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
        // Root-relative Location containing `://` in its query string is NOT mistaken for a scheme.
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
        // HTTPS-only invariant rejects downgrades to http:// or other schemes.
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
        // LocalLoopbackOnly (update-test) enforces loopback 127.0.0.1:<port>/... on every redirect.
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

    /// Verifies that chunked responses with HTTP trailers do NOT corrupt the streamed body.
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

    /// Verifies per-hop proxy re-evaluation across redirects:
    /// 1) Hop 1 bypassed (`Direct`) redirects to Hop 2 routed through a proxy (`UseSystem`).
    /// 2) Hop 1 routed through a proxy (`UseSystem`) redirects to Hop 2 bypassed (`Direct`).
    #[test]
    fn redirects_reevaluate_proxy_and_bypass_per_hop() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        // Origin server: /redirect-to-proxied -> 302 to http://sebtype-hop2.invalid/payload;
        // /direct-payload -> 200 "from-direct".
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

        // Proxy server: handles hop 2 for sebtype-hop2.invalid AND hop 1 redirect for
        // sebtype-hop1.invalid -> 302 to origin /direct-payload.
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

        // Case 1: Hop 1 Direct (127.0.0.1) -> Hop 2 Proxied (sebtype-hop2.invalid).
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

        // Case 2: Hop 1 Proxied (sebtype-hop1.invalid) -> Hop 2 Direct (127.0.0.1).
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
