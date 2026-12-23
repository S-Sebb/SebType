//! Native Rust sync client for SebType (#12, #14, #272, #273, #409, #452, #870).
//!
//! Speaks the `/v1/files` HTTP Basic-auth protocol wire-compatibly with Android and v0.3.x+ peers,
//! without spawning Python. Uses `curl` (built into Linux and Windows 10+) through [`crate::proxy`]
//! so sync honors OS system proxies (WinHTTP/PAC/WPAD on Windows, KDE/GNOME/D-Bus ProxyResolver on
//! Linux) as well as explicit proxy environment variables (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`,
//! `NO_PROXY`) and bypasses loopback directly.

use crate::{proto, proxy, sync::Check, update};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{self, BufRead, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub const MOZC_FILE: &str = "mozc_dictionary.txt";
pub const WORDS_FILE: &str = "userdictionary.json";
pub const ZH_FILE: &str = "zh_my_words.userdb.txt";
pub const LEARNED_FILE: &str = "mozc_learned.txt";
pub const LEARNED_DIR: &str = "mozc_learned";
pub const OWN_LEARNED: &str = "mozc_learned.own";
/// `core`'s `learned::kMaxBytes`: a larger record isn't taken in.
pub const MAX_LEARNED: u64 = 1 << 20;

pub const PHRASES: &str = "custom_phrase.txt";
pub const MARKER: &str = "# SebType: My words";
pub const DELETED: &str = "#-\t";
pub const DICTIONARY: &str = "SebType";
pub const NOUN: usize = 1;

/// Mozc's parts of speech, in the exact order of its `PosType` enum, by the names its export and
/// import use. Wire-identical to Android's `MozcWordSync` and pre-#870 `sebtype_sync.py`.
pub const POS: [&str; 45] = [
    "品詞なし",
    "名詞",
    "短縮よみ",
    "サジェストのみ",
    "固有名詞",
    "人名",
    "姓",
    "名",
    "組織",
    "地名",
    "名詞サ変",
    "名詞形動",
    "数",
    "アルファベット",
    "記号",
    "顔文字",
    "副詞",
    "連体詞",
    "接続詞",
    "感動詞",
    "接頭語",
    "助数詞",
    "接尾一般",
    "接尾人名",
    "接尾地名",
    "動詞ワ行五段",
    "動詞カ行五段",
    "動詞サ行五段",
    "動詞タ行五段",
    "動詞ナ行五段",
    "動詞マ行五段",
    "動詞ラ行五段",
    "動詞ガ行五段",
    "動詞バ行五段",
    "動詞ハ行四段",
    "動詞一段",
    "動詞カ変",
    "動詞サ変",
    "動詞ザ変",
    "動詞ラ変",
    "形容詞",
    "終助詞",
    "句読点",
    "独立語",
    "抑制単語",
];

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static DICT_ID_SEQ: AtomicU64 = AtomicU64::new(1);

// --- Name validation ---

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

/// Device or user ID: `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`.
pub fn is_valid_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..].iter().all(|&b| is_ident_char(b))
}

/// Rime snapshot file: `[A-Za-z0-9][A-Za-z0-9._-]{0,99}\.userdb\.txt`.
pub fn is_rime_file(s: &str) -> bool {
    let Some(stem) = s.strip_suffix(".userdb.txt") else {
        return false;
    };
    let bytes = stem.as_bytes();
    (1..=100).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..].iter().all(|&b| is_ident_char(b))
}

pub fn is_synced_file(name: &str) -> bool {
    is_rime_file(name) || matches!(name, MOZC_FILE | WORDS_FILE | LEARNED_FILE)
}

// --- Atomic file helpers ---

pub fn write_file_atomic(path: &Path, body: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".sebtype-sync-{pid}-{seq}.tmp"));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        match opts.open(&tmp) {
            Ok(mut file) => {
                let res = file.write_all(body);
                drop(file);
                if let Err(e) = res {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
                if let Err(e) = fs::rename(&tmp, path) {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create temporary file",
    ))
}

struct TempFile(PathBuf);

impl TempFile {
    fn create(prefix: &str, contents: Option<&[u8]>) -> io::Result<Self> {
        let dir = std::env::temp_dir();
        fs::create_dir_all(&dir)?;
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("{prefix}-{pid}-{seq}.tmp"));
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            match opts.open(&path) {
                Ok(mut file) => {
                    if let Some(bytes) = contents {
                        if let Err(e) = file.write_all(bytes) {
                            drop(file);
                            let _ = fs::remove_file(&path);
                            return Err(e);
                        }
                    }
                    // Close before curl opens it (Windows sharing semantics).
                    drop(file);
                    return Ok(Self(path));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create temporary file",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// --- HTTP transport over curl + crate::proxy ---

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub enum TransportError {
    Tls(String),
    Network(String),
    Io(io::Error),
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tls(m) => write!(f, "TLS error: {m}"),
            Self::Network(m) => write!(f, "network error: {m}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

pub trait HttpTransport {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<HttpResponse, TransportError>;
}

/// Native HTTP client backed by system `curl` and [`crate::proxy`]:
/// - Follows zero redirects (`--max-redirs 0`, no `-L`) so credentials never leave the configured URL.
/// - Passes `Authorization` over stdin config (`-K -`) so the login never touches command lines or disk.
/// - Resolves OS system proxy and explicit proxy env vars via [`crate::proxy::resolve_for_url`].
/// - Classifies TLS exit codes separately from network/unreachable failures (#452).
pub struct CurlTransport {
    base: String,
    auth_header: String,
    max_time_secs: Option<u32>,
    #[cfg(test)]
    proxy_override: Option<proxy::ProxyDecision>,
}

impl CurlTransport {
    pub fn new(server: &str, user: &str, password: &str) -> Self {
        let b64 = base64_encode(format!("{user}:{password}").as_bytes());
        Self {
            base: server.trim_end_matches('/').to_string(),
            auth_header: format!("Authorization: Basic {b64}"),
            max_time_secs: None,
            #[cfg(test)]
            proxy_override: None,
        }
    }

    pub fn with_max_time(mut self, secs: u32) -> Self {
        self.max_time_secs = Some(secs);
        self
    }

    #[cfg(test)]
    fn with_proxy_decision(mut self, decision: proxy::ProxyDecision) -> Self {
        self.proxy_override = Some(decision);
        self
    }
}

fn is_curl_tls_exit_code(code: i32) -> bool {
    matches!(
        code,
        35  // CURLE_SSL_CONNECT_ERROR
        | 51 // CURLE_PEER_FAILED_VERIFICATION (legacy)
        | 58 // CURLE_SSL_CERTPROBLEM
        | 59 // CURLE_SSL_CIPHER
        | 60 // CURLE_PEER_FAILED_VERIFICATION
        | 66 // CURLE_SSL_ENGINE_INITFAILED
        | 77 // CURLE_SSL_CACERT_BADFILE
        | 80 // CURLE_SSL_SHUTDOWN_FAILED
        | 82 // CURLE_SSL_CRL_BADFILE
        | 83 // CURLE_SSL_ISSUER_ERROR
        | 90 // CURLE_SSL_PINNEDPUBKEYNOTMATCH
        | 91 // CURLE_SSL_INVALIDCERTSTATUS
        | 98 // CURLE_SSL_CLIENTCERT / TLS error
    )
}

fn parse_http_status_line(line: &str) -> Option<u16> {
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

/// Parses final non-1xx HTTP status code from curl's `-D <header_file>` dump.
fn read_final_http_status(path: &Path) -> io::Result<u16> {
    const MAX_HEADER_FILE_BYTES: u64 = 128 * 1024;
    let file = fs::File::open(path)?;
    let mut reader = io::BufReader::new(file.take(MAX_HEADER_FILE_BYTES));
    let mut line = String::new();
    let mut final_status = None;
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let status_line = line.trim_end_matches(['\r', '\n']);
        if status_line.is_empty() {
            continue;
        }
        let status = parse_http_status_line(status_line).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected HTTP status line: {status_line}"),
            )
        })?;
        // Consume headers for this response block until blank line.
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 || line.trim_end_matches(['\r', '\n']).is_empty() {
                break;
            }
        }
        if !(100..200).contains(&status) {
            final_status = Some(status);
            break;
        }
    }
    final_status.ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "empty HTTP response"))
}

impl HttpTransport for CurlTransport {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<HttpResponse, TransportError> {
        #[cfg(test)]
        let skip_base_validation = self.proxy_override.is_some();
        #[cfg(not(test))]
        let skip_base_validation = false;
        let base = if skip_base_validation {
            self.base.clone()
        } else {
            crate::sync::normalize_server(&self.base)
                .ok_or_else(|| TransportError::Network("invalid sync server URL".into()))?
        };
        let url = format!("{base}{path}");
        let proto = if url.starts_with("https://") {
            "=https"
        } else if url.starts_with("http://") {
            "=http"
        } else {
            return Err(TransportError::Network(
                "unsupported sync server URL scheme".into(),
            ));
        };

        let header_file = TempFile::create("sebtype-sync-hdr", None).map_err(TransportError::Io)?;
        let body_file = match body {
            Some(bytes) => Some(
                TempFile::create("sebtype-sync-body", Some(bytes)).map_err(TransportError::Io)?,
            ),
            None => None,
        };

        #[cfg(test)]
        let decision = self
            .proxy_override
            .clone()
            .unwrap_or_else(|| proxy::resolve_for_url(&url));
        #[cfg(not(test))]
        let decision = proxy::resolve_for_url(&url);
        let mut cmd = Command::new("curl");
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
        cmd.args([
            "-q",
            "-sS",
            "--globoff",
            "--limit-rate",
            "35M",
            "--suppress-connect-headers",
            "--max-redirs",
            "0",
            "--proto",
            proto,
            "-A",
            "SebType-Configurator",
            "-X",
            method,
            "-K",
            "-",
        ]);
        #[cfg(target_os = "windows")]
        cmd.arg("--ssl-revoke-best-effort");
        cmd.arg("-D").arg(header_file.path());

        if let Some(secs) = self.max_time_secs {
            cmd.args(["--max-time", &secs.to_string()]);
        } else {
            cmd.args([
                "--connect-timeout",
                "15",
                "--speed-time",
                "30",
                "--speed-limit",
                "1",
            ]);
        }

        if let Some(ref bf) = body_file {
            let mut arg = std::ffi::OsString::from("@");
            arg.push(bf.path());
            cmd.arg("--data-binary").arg(arg);
            cmd.args([
                "-H",
                "Content-Type: application/octet-stream",
                "-H",
                "Expect:",
            ]);
        }

        let injected_proxy = match &decision {
            proxy::ProxyDecision::UseSystem(resolved) => {
                proxy::apply_resolved_to_curl(&mut cmd, &url, resolved);
                resolved.proxy_url.clone()
            }
            _ => None,
        };

        cmd.arg("--").arg(&url);

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(TransportError::Io)?;

        // Pass the Basic auth header only via curl's stdin config (pure ASCII base64, never argv/disk).
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "header = \"{}\"", self.auth_header);
        }

        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let stderr_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_string()
        });

        let mut resp_body = Vec::new();
        let read_res = stdout.read_to_end(&mut resp_body);
        drop(stdout);
        let status = child.wait().map_err(TransportError::Io)?;
        let stderr_text = stderr_thread.join().unwrap_or_default();
        read_res.map_err(TransportError::Io)?;

        if !status.success() {
            let msg = proxy::sanitize_error_with_proxy(&stderr_text, injected_proxy.as_deref());
            if let Some(code) = status.code() {
                if is_curl_tls_exit_code(code) {
                    return Err(TransportError::Tls(msg));
                }
            }
            return Err(TransportError::Network(msg));
        }

        let http_status = read_final_http_status(header_file.path())
            .map_err(|e| TransportError::Network(e.to_string()))?;
        Ok(HttpResponse {
            status: http_status,
            body: resp_body,
        })
    }
}

// --- Sync protocol client ---

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct RemoteFile {
    pub device: String,
    pub name: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug)]
pub enum ClientError {
    Login,
    Http(u16),
    NotSebType,
    Tls(String),
    Network(String),
    Io(io::Error),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Login => write!(f, "login failed"),
            Self::Http(code) => write!(f, "HTTP {code}"),
            Self::NotSebType => write!(f, "not a SebType sync server"),
            Self::Tls(m) => write!(f, "TLS error: {m}"),
            Self::Network(m) => write!(f, "network error: {m}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl From<TransportError> for ClientError {
    fn from(e: TransportError) -> Self {
        match e {
            TransportError::Tls(m) => Self::Tls(m),
            TransportError::Network(m) => Self::Network(m),
            TransportError::Io(e) => Self::Io(e),
        }
    }
}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

pub struct Client<T: HttpTransport = CurlTransport> {
    transport: T,
}

impl Client<CurlTransport> {
    pub fn new(server: &str, user: &str, password: &str) -> Self {
        Self {
            transport: CurlTransport::new(server, user, password),
        }
    }

    pub fn with_max_time(mut self, secs: u32) -> Self {
        self.transport = self.transport.with_max_time(secs);
        self
    }
}

impl<T: HttpTransport> Client<T> {
    #[cfg(test)]
    pub fn with_transport(transport: T) -> Self {
        Self { transport }
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<Vec<u8>, ClientError> {
        let resp = self.transport.request(method, path, body)?;
        match resp.status {
            200..=299 => Ok(resp.body),
            401 | 403 => Err(ClientError::Login),
            code => Err(ClientError::Http(code)),
        }
    }

    pub fn files(&self) -> Result<Vec<RemoteFile>, ClientError> {
        let raw = self.request("GET", "/v1/files", None)?;
        let val: serde_json::Value =
            serde_json::from_slice(&raw).map_err(|_| ClientError::NotSebType)?;
        let arr = val
            .as_object()
            .and_then(|o| o.get("files"))
            .and_then(|v| v.as_array())
            .ok_or(ClientError::NotSebType)?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let rf: RemoteFile =
                serde_json::from_value(item.clone()).map_err(|_| ClientError::NotSebType)?;
            out.push(rf);
        }
        Ok(out)
    }

    pub fn delete_all(&self) -> Result<(), ClientError> {
        self.request("DELETE", "/v1/files", None)?;
        Ok(())
    }
}

/// Checks the address and login with one `GET /v1/files` (no redirects) and classifies the result.
pub fn check<T: HttpTransport>(client: &Client<T>) -> Check {
    match client.files() {
        Ok(_) => Check::Connected,
        Err(ClientError::Login) => Check::LoginFailed,
        Err(ClientError::Tls(_)) => Check::Tls,
        Err(ClientError::Http(_) | ClientError::NotSebType) => Check::NotSebType,
        Err(ClientError::Network(_) | ClientError::Io(_)) => Check::Unreachable,
    }
}

// --- Rime installation.yaml ---

/// `(installation_id, sync_dir)` from `<rime_dir>/installation.yaml`.
pub fn rime_installation(rime_dir: &Path) -> io::Result<(String, PathBuf)> {
    let text = fs::read_to_string(rime_dir.join("installation.yaml"))?;
    let mut id: Option<String> = None;
    let mut sync_dir: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        if key != "installation_id" && key != "sync_dir" {
            continue;
        }
        let val = raw_val.trim();
        if val.contains('#') {
            continue;
        }
        let val = val
            .strip_prefix('"')
            .unwrap_or(val)
            .strip_suffix('"')
            .unwrap_or(val)
            .trim();
        if key == "installation_id" {
            id = Some(val.to_string());
        } else {
            sync_dir = Some(val.to_string());
        }
    }
    let id = id.filter(|s| !s.is_empty()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "installation.yaml missing installation_id",
        )
    })?;
    let sync = match sync_dir.filter(|s| !s.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => rime_dir.join("sync"),
    };
    Ok((id, sync))
}

// --- Mozc user_dictionary.db protobuf helpers (#14, #273) ---

pub type WordTuple = (String, String, usize, String);

fn bad_proto(e: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}

fn next_dict_id() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let seq = DICT_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut x =
        nanos ^ (u64::from(std::process::id()) << 32) ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    // SplitMix64 mixing so consecutive calls always produce distinct non-zero 63-bit IDs.
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x & ((1u64 << 63) - 1)) | 1
}

/// `(reading, word, part_of_speech_index, comment)` of every user-registered word in enabled,
/// non-removed dictionaries (excluding removed and auto-registered entries).
pub fn mozc_words(db: &[u8]) -> io::Result<Vec<WordTuple>> {
    let mut words = Vec::new();
    for f in proto::fields(db).map_err(bad_proto)? {
        if f.number != 2 {
            continue;
        }
        let dict_fields = proto::fields(f.bytes).map_err(bad_proto)?;
        let mut enabled = 1u64;
        let mut removed = 0u64;
        for df in &dict_fields {
            match df.number {
                2 => enabled = df.varint.unwrap_or(0),
                5 => removed = df.varint.unwrap_or(0),
                _ => {}
            }
        }
        if enabled == 0 || removed != 0 {
            continue;
        }
        for df in &dict_fields {
            if df.number != 4 {
                continue;
            }
            let entry_fields = proto::fields(df.bytes).map_err(bad_proto)?;
            let mut reading: &[u8] = b"";
            let mut word: &[u8] = b"";
            let mut comment: &[u8] = b"";
            let mut pos = NOUN as u64;
            let mut e_removed = 0u64;
            let mut auto_reg = 0u64;
            for ef in &entry_fields {
                match ef.number {
                    1 => reading = ef.bytes,
                    2 => word = ef.bytes,
                    4 => comment = ef.bytes,
                    5 => pos = ef.varint.unwrap_or(NOUN as u64),
                    10 => e_removed = ef.varint.unwrap_or(0),
                    11 => auto_reg = ef.varint.unwrap_or(0),
                    _ => {}
                }
            }
            if e_removed == 0 && auto_reg == 0 && !reading.is_empty() && !word.is_empty() {
                let pos_idx = if (pos as usize) < POS.len() {
                    pos as usize
                } else {
                    NOUN
                };
                words.push((
                    String::from_utf8_lossy(reading).into_owned(),
                    String::from_utf8_lossy(word).into_owned(),
                    pos_idx,
                    String::from_utf8_lossy(comment).into_owned(),
                ));
            }
        }
    }
    Ok(words)
}

/// Returns `db` with `words` added to SebType's `"SebType"` dictionary (created if absent),
/// preserving all other dictionaries and fields verbatim.
pub fn mozc_add(db: &[u8], words: &[WordTuple]) -> io::Result<Vec<u8>> {
    let mut entries = Vec::new();
    for (r, w, p, c) in words {
        let mut entry = proto::bytes_field(1, r.as_bytes());
        entry.extend(proto::bytes_field(2, w.as_bytes()));
        entry.extend(proto::varint_field(5, *p as u64));
        if !c.is_empty() {
            entry.extend(proto::bytes_field(4, c.as_bytes()));
        }
        entries.extend(proto::bytes_field(4, &entry));
    }

    let mut out = Vec::with_capacity(db.len() + entries.len() + 64);
    for f in proto::fields(db).map_err(bad_proto)? {
        if !entries.is_empty() && f.number == 2 {
            let dict_fields = proto::fields(f.bytes).map_err(bad_proto)?;
            let mut name: &[u8] = b"";
            let mut removed = 0u64;
            for df in &dict_fields {
                match df.number {
                    3 => name = df.bytes,
                    5 => removed = df.varint.unwrap_or(0),
                    _ => {}
                }
            }
            if name == DICTIONARY.as_bytes() && removed == 0 {
                let mut merged = Vec::with_capacity(f.bytes.len() + entries.len());
                merged.extend_from_slice(f.bytes);
                merged.extend_from_slice(&entries);
                out.extend(proto::bytes_field(2, &merged));
                entries.clear();
                continue;
            }
        }
        out.extend_from_slice(f.whole);
    }

    if !entries.is_empty() {
        let mut dict = proto::varint_field(1, next_dict_id());
        dict.extend(proto::varint_field(2, 1));
        dict.extend(proto::bytes_field(3, DICTIONARY.as_bytes()));
        dict.extend(entries);
        out.extend(proto::bytes_field(2, &dict));
    }
    Ok(out)
}

/// Returns `db` without enabled-dictionary entries whose `(reading, word)` is in `keys`.
pub fn mozc_remove(db: &[u8], keys: &HashSet<(String, String)>) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(db.len());
    for f in proto::fields(db).map_err(bad_proto)? {
        if f.number != 2 {
            out.extend_from_slice(f.whole);
            continue;
        }
        let dict_fields = proto::fields(f.bytes).map_err(bad_proto)?;
        let mut enabled = 1u64;
        let mut removed = 0u64;
        for df in &dict_fields {
            match df.number {
                2 => enabled = df.varint.unwrap_or(0),
                5 => removed = df.varint.unwrap_or(0),
                _ => {}
            }
        }
        if enabled == 0 || removed != 0 {
            out.extend_from_slice(f.whole);
            continue;
        }
        let mut kept = Vec::with_capacity(f.bytes.len());
        for df in &dict_fields {
            if df.number != 4 {
                kept.extend_from_slice(df.whole);
                continue;
            }
            let entry_fields = proto::fields(df.bytes).map_err(bad_proto)?;
            let mut reading: &[u8] = b"";
            let mut word: &[u8] = b"";
            for ef in &entry_fields {
                match ef.number {
                    1 => reading = ef.bytes,
                    2 => word = ef.bytes,
                    _ => {}
                }
            }
            let key = (
                String::from_utf8_lossy(reading).into_owned(),
                String::from_utf8_lossy(word).into_owned(),
            );
            if !keys.contains(&key) {
                kept.extend_from_slice(df.whole);
            }
        }
        out.extend(proto::bytes_field(2, &kept));
    }
    Ok(out)
}

pub fn read_mozc(db_path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(db_path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// --- 3-way merge for mozc_dictionary.txt & zh_my_words.userdb.txt (#272, #273) ---

pub type Key = (String, String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub reading: String,
    pub word: String,
    pub pos: usize,
    pub comment: String,
    pub time: u64,
    pub deleted: bool,
}

impl Entry {
    pub fn new(
        reading: impl Into<String>,
        word: impl Into<String>,
        pos: usize,
        comment: impl Into<String>,
        time: u64,
        deleted: bool,
    ) -> Self {
        Self {
            reading: reading.into(),
            word: word.into(),
            pos,
            comment: comment.into(),
            time,
            deleted,
        }
    }

    pub fn key(&self) -> Key {
        (self.reading.clone(), self.word.clone())
    }

    /// Which of two changes to a word wins: the newer, an addition on a tie, then POS name order.
    pub fn rank(&self) -> (u64, bool, &'static str) {
        (self.time, !self.deleted, POS[self.pos])
    }
}

pub fn parse_entries(data: &[u8]) -> BTreeMap<Key, Entry> {
    let text = String::from_utf8_lossy(data);
    let text = text.trim_start_matches('\u{feff}');
    let mut entries: BTreeMap<Key, Entry> = BTreeMap::new();
    for raw_line in text.lines() {
        let (deleted, line) = if let Some(rest) = raw_line.strip_prefix(DELETED) {
            (true, rest)
        } else if raw_line.starts_with('#') {
            continue;
        } else {
            (false, raw_line)
        };
        let parts: Vec<&str> = line.split('\t').collect();
        let f0 = parts.first().copied().unwrap_or("");
        let f1 = parts.get(1).copied().unwrap_or("");
        let f2 = parts.get(2).copied().unwrap_or("");
        let f3 = parts.get(3).copied().unwrap_or("");
        let f4 = parts.get(4).copied().unwrap_or("");
        if f0.is_empty() || f1.is_empty() || (!deleted && parts.len() < 3) {
            continue;
        }
        let pos = POS.iter().position(|&p| p == f2).unwrap_or(NOUN);
        let time = if !f4.is_empty() && f4.bytes().all(|b| b.is_ascii_digit()) {
            f4.parse::<u64>().unwrap_or(0)
        } else {
            0
        };
        let e = Entry::new(f0, f1, pos, f3, time, deleted);
        let key = e.key();
        match entries.get(&key) {
            Some(prev) if e.rank() <= prev.rank() => {}
            _ => {
                entries.insert(key, e);
            }
        }
    }
    entries
}

pub fn format_entries(entries: &BTreeMap<Key, Entry>) -> Vec<u8> {
    let mut lines: Vec<String> = Vec::with_capacity(entries.len());
    for e in entries.values() {
        if e.deleted {
            lines.push(format!(
                "{DELETED}{}\t{}\t\t\t{}",
                e.reading, e.word, e.time
            ));
        } else if e.time != 0 {
            lines.push(format!(
                "{}\t{}\t{}\t{}\t{}",
                e.reading, e.word, POS[e.pos], e.comment, e.time
            ));
        } else if !e.comment.is_empty() {
            lines.push(format!(
                "{}\t{}\t{}\t{}",
                e.reading, e.word, POS[e.pos], e.comment
            ));
        } else {
            lines.push(format!("{}\t{}\t{}", e.reading, e.word, POS[e.pos]));
        }
    }
    lines.sort();
    let mut out = String::new();
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    out.into_bytes()
}

/// Brings this device's own sync file (`own`, `None` before its first sync) up to date with `words`,
/// dating what changed since.
pub fn stamp(
    own: Option<&BTreeMap<Key, Entry>>,
    words: Option<&[WordTuple]>,
    now: u64,
) -> BTreeMap<Key, Entry> {
    let Some(words) = words else {
        return own.cloned().unwrap_or_default();
    };
    let first = own.is_none();
    let mut own = own.cloned().unwrap_or_default();

    let when = |prev: Option<&Entry>| -> u64 {
        if first {
            0
        } else if let Some(e) = prev {
            now.max(e.time.saturating_add(1))
        } else {
            now
        }
    };

    let mut have: HashMap<Key, (usize, String)> = HashMap::new();
    for (r, w, p, c) in words {
        have.insert((r.clone(), w.clone()), (*p, c.clone()));
    }

    for (key, (pos, comment)) in &have {
        let prev = own.get(key).cloned();
        match prev {
            None => {
                own.insert(
                    key.clone(),
                    Entry::new(
                        key.0.clone(),
                        key.1.clone(),
                        *pos,
                        comment.clone(),
                        when(None),
                        false,
                    ),
                );
            }
            Some(ref e) if e.deleted || e.pos != *pos => {
                let t = when(Some(e));
                own.insert(
                    key.clone(),
                    Entry::new(
                        key.0.clone(),
                        key.1.clone(),
                        *pos,
                        comment.clone(),
                        t,
                        false,
                    ),
                );
            }
            Some(ref e) if e.comment != *comment => {
                own.insert(
                    key.clone(),
                    Entry::new(
                        key.0.clone(),
                        key.1.clone(),
                        *pos,
                        comment.clone(),
                        e.time,
                        false,
                    ),
                );
            }
            Some(_) => {}
        }
    }

    let existing_keys: Vec<Key> = own.keys().cloned().collect();
    for key in existing_keys {
        let e = own[&key].clone();
        if !e.deleted && !have.contains_key(&key) {
            let t = when(Some(&e));
            own.insert(key.clone(), Entry::new(key.0, key.1, NOUN, "", t, true));
        }
    }
    own
}

/// Takes another device's file `new` (and the copy `old` taken of it last time) into `own`; returns
/// the changes that win and must be applied to this device's dictionary.
pub fn merge(own: &mut BTreeMap<Key, Entry>, new: &[u8], old: Option<&[u8]>) -> Vec<Entry> {
    let before = parse_entries(old.unwrap_or(b""));
    let mut changes = Vec::new();
    for (key, e) in parse_entries(new) {
        let mine = own.get(&key);
        let wins = if e.time != 0 {
            mine.is_none_or(|m| e.rank() > m.rank())
        } else {
            mine.is_none() && !before.contains_key(&key) && !e.deleted
        };
        if !wins {
            continue;
        }
        let mine_absent_or_deleted = mine.is_none_or(|m| m.deleted);
        own.insert(key, e.clone());
        if !(e.deleted && mine_absent_or_deleted) {
            changes.push(e);
        }
    }
    changes
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn own_file(
    own_path: &Path,
    words: Option<&[WordTuple]>,
    now: Option<u64>,
) -> io::Result<BTreeMap<Key, Entry>> {
    let prev = match fs::read(own_path) {
        Ok(bytes) => Some(parse_entries(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let stamped = stamp(prev.as_ref(), words, now.unwrap_or_else(now_millis));
    write_file_atomic(own_path, &format_entries(&stamped))?;
    Ok(stamped)
}

pub fn own_mozc(
    db_path: &Path,
    own_path: &Path,
    now: Option<u64>,
) -> io::Result<BTreeMap<Key, Entry>> {
    let words = match read_mozc(db_path)? {
        Some(db) => Some(mozc_words(&db)?),
        None => None,
    };
    own_file(own_path, words.as_deref(), now)
}

pub fn mozc_take_in(
    db_path: &Path,
    own_path: &Path,
    new: &[u8],
    old: Option<&[u8]>,
    now: Option<u64>,
) -> io::Result<usize> {
    let mut own = own_mozc(db_path, own_path, now)?;
    let comments: HashMap<Key, String> = own
        .iter()
        .map(|(k, e)| (k.clone(), e.comment.clone()))
        .collect();
    let changes = merge(&mut own, new, old);
    if !changes.is_empty() {
        let mut db = read_mozc(db_path)?.unwrap_or_default();
        if !db.is_empty() {
            let mut backup = db_path.as_os_str().to_owned();
            backup.push(".sebtype-backup");
            fs::copy(db_path, PathBuf::from(backup))?;
        }
        let remove_keys: HashSet<Key> = changes.iter().map(Entry::key).collect();
        db = mozc_remove(&db, &remove_keys)?;
        let added: Vec<WordTuple> = changes
            .iter()
            .filter(|e| !e.deleted)
            .map(|e| {
                let comment = if !e.comment.is_empty() {
                    e.comment.clone()
                } else {
                    comments.get(&e.key()).cloned().unwrap_or_default()
                };
                (e.reading.clone(), e.word.clone(), e.pos, comment)
            })
            .collect();
        db = mozc_add(&db, &added)?;
        write_file_atomic(db_path, &db)?;
    }
    // Written after the dictionary so a sync cut off in between takes the file in again.
    write_file_atomic(own_path, &format_entries(&own))?;
    Ok(changes.len())
}

// --- Chinese My words in custom_phrase.txt (#272) ---

pub fn rime_words(rime_dir: &Path) -> io::Result<Option<Vec<WordTuple>>> {
    let text = match fs::read_to_string(rime_dir.join(PHRASES)) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let lines: Vec<&str> = text.lines().collect();
    let Some(at) = lines.iter().position(|&l| l == MARKER) else {
        return Ok(None);
    };
    let mut words = Vec::new();
    for line in &lines[at + 1..] {
        let mut parts = line.split('\t');
        let word = parts.next().unwrap_or("");
        let pinyin = parts.next().unwrap_or("");
        if !word.is_empty() && !pinyin.is_empty() {
            words.push((pinyin.to_string(), word.to_string(), NOUN, String::new()));
        }
    }
    Ok(Some(words))
}

pub fn save_rime_words(rime_dir: &Path, words: &[Key], gone: &HashSet<Key>) -> io::Result<()> {
    let path = rime_dir.join(PHRASES);
    let mut lines: Vec<String> = match fs::read_to_string(&path) {
        Ok(t) => t.lines().map(str::to_string).collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    if !lines.iter().any(|l| l == MARKER) {
        lines.push(MARKER.to_string());
    }
    let at = lines.iter().position(|l| l == MARKER).unwrap() + 1;
    let mut body: Vec<String> = lines[..at].to_vec();
    for line in &lines[at..] {
        let mut parts = line.split('\t');
        let key = match (parts.next(), parts.next()) {
            (Some(w), Some(p)) => Some((p.to_string(), w.to_string())),
            _ => None,
        };
        if key.as_ref().is_none_or(|k| !gone.contains(k)) {
            body.push(line.clone());
        }
    }
    for (pinyin, word) in words {
        body.push(format!("{word}\t{pinyin}"));
    }
    let mut out = String::new();
    for line in body {
        out.push_str(&line);
        out.push('\n');
    }
    write_file_atomic(&path, out.as_bytes())
}

pub fn rime_take_in(
    rime_dir: &Path,
    own_path: &Path,
    new: &[u8],
    old: Option<&[u8]>,
    now: Option<u64>,
) -> io::Result<usize> {
    let have = rime_words(rime_dir)?;
    let mut own = own_file(own_path, have.as_deref(), now)?;
    let changes = merge(&mut own, new, old);
    if !changes.is_empty() {
        let added: Vec<Key> = changes
            .iter()
            .filter(|e| !e.deleted)
            .map(Entry::key)
            .collect();
        let gone: HashSet<Key> = changes.iter().map(Entry::key).collect();
        save_rime_words(rime_dir, &added, &gone)?;
    }
    write_file_atomic(own_path, &format_entries(&own))?;
    Ok(changes.len())
}

// --- Own learned device IDs (#409) ---

pub fn own_learned(mozc_dir: &Path) -> io::Result<BTreeSet<String>> {
    match fs::read_to_string(mozc_dir.join(OWN_LEARNED)) {
        Ok(text) => Ok(text.split_whitespace().map(str::to_string).collect()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(e),
    }
}

// --- Pull and Push ---

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PullCounts {
    pub files: usize,
    pub mozc_words: usize,
    pub rime_words: usize,
    pub learned: usize,
}

pub fn pull<T: HttpTransport>(
    client: &Client<T>,
    device: &str,
    sync_dir: &Path,
    mozc_db: Option<&Path>,
    rime_dir: Option<&Path>,
) -> Result<PullCounts, ClientError> {
    let mut counts = PullCounts::default();
    let mine = match mozc_db.and_then(Path::parent) {
        Some(dir) => own_learned(dir)?,
        None => BTreeSet::new(),
    };
    let own_zh = sync_dir.join(device).join(ZH_FILE);
    if rime_dir.is_some() && !own_zh.is_file() {
        // A client from before #272 kept copies of other devices' Chinese files without taking
        // their words in: clear them before own_zh starts so an interrupted first sync retries all.
        match fs::read_dir(sync_dir) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry?;
                    let p = entry.path().join(ZH_FILE);
                    match fs::remove_file(&p) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e.into()),
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }

    for f in client.files()? {
        if f.device == device
            || !(is_valid_name(&f.device) && is_synced_file(&f.name))
            || f.name == WORDS_FILE
            || ((f.name == MOZC_FILE || f.name == LEARNED_FILE) && mozc_db.is_none())
            || (f.name == LEARNED_FILE && f.size > MAX_LEARNED)
            || (f.name == LEARNED_FILE && mine.contains(&f.device))
            || (f.name == ZH_FILE && rime_dir.is_none())
        {
            continue;
        }
        let path = if f.name == LEARNED_FILE {
            let mozc_dir = mozc_db.unwrap().parent().unwrap_or_else(|| Path::new("."));
            mozc_dir.join(LEARNED_DIR).join(format!("{}.txt", f.device))
        } else {
            sync_dir.join(&f.device).join(&f.name)
        };
        let old = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(ref existing) = old {
            if update::sha256_bytes(existing) == f.sha256 {
                continue;
            }
        }
        let body = client.request("GET", &format!("/v1/files/{}/{}", f.device, f.name), None)?;
        if f.name == LEARNED_FILE && body.len() as u64 > MAX_LEARNED {
            continue;
        }
        if f.name == MOZC_FILE {
            let own = sync_dir.join(device).join(MOZC_FILE);
            counts.mozc_words += mozc_take_in(mozc_db.unwrap(), &own, &body, old.as_deref(), None)?;
        } else if f.name == ZH_FILE {
            counts.rime_words +=
                rime_take_in(rime_dir.unwrap(), &own_zh, &body, old.as_deref(), None)?;
        } else if f.name == LEARNED_FILE {
            counts.learned += 1;
        }
        write_file_atomic(&path, &body)?;
        counts.files += 1;
    }
    Ok(counts)
}

pub fn push<T: HttpTransport>(
    client: &Client<T>,
    device: &str,
    sync_dir: &Path,
    mozc_db: Option<&Path>,
    rime_dir: Option<&Path>,
) -> Result<usize, ClientError> {
    let remote: HashMap<String, String> = client
        .files()?
        .into_iter()
        .filter(|f| f.device == device)
        .map(|f| (f.name, f.sha256))
        .collect();

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let folder = sync_dir.join(device);
    if let Some(rd) = rime_dir {
        own_file(&folder.join(ZH_FILE), rime_words(rd)?.as_deref(), None)?;
    }
    match fs::read_dir(&folder) {
        Ok(entries) => {
            let mut names = Vec::new();
            for entry in entries {
                let entry = entry?;
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
            names.sort();
            for name in names {
                if is_rime_file(&name) {
                    let p = folder.join(&name);
                    if p.is_file() {
                        files.insert(name, fs::read(&p)?);
                    }
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    if let Some(db) = mozc_db {
        let own = own_mozc(db, &folder.join(MOZC_FILE), None)?;
        files.insert(MOZC_FILE.to_string(), format_entries(&own));
        let mozc_dir = db.parent().unwrap_or_else(|| Path::new("."));
        match fs::read(mozc_dir.join(LEARNED_FILE)) {
            Ok(learned_bytes) => {
                files.insert(LEARNED_FILE.to_string(), learned_bytes);
                let mut mine = own_learned(mozc_dir)?;
                if mine.insert(device.to_string()) {
                    let mut ids = String::new();
                    for d in &mine {
                        ids.push_str(d);
                        ids.push('\n');
                    }
                    write_file_atomic(&mozc_dir.join(OWN_LEARNED), ids.as_bytes())?;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }

    let mut count = 0usize;
    for (name, body) in files {
        let sha = update::sha256_bytes(&body);
        if remote.get(&name).map(String::as_str) != Some(sha.as_str()) {
            match client.request("PUT", &format!("/v1/files/{device}/{name}"), Some(&body)) {
                Ok(_) => count += 1,
                // A server from before #409 keeps no learned conversions: the rest still syncs.
                Err(ClientError::Http(404)) if name == LEARNED_FILE => continue,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(count)
}

pub fn pull_rime_dir<T: HttpTransport>(
    client: &Client<T>,
    rime_dir: &Path,
    mozc_db: Option<&Path>,
) -> Result<PullCounts, ClientError> {
    let (device, sync_dir) = rime_installation(rime_dir)?;
    pull(client, &device, &sync_dir, mozc_db, Some(rime_dir))
}

pub fn push_rime_dir<T: HttpTransport>(
    client: &Client<T>,
    rime_dir: &Path,
    mozc_db: Option<&Path>,
) -> Result<usize, ClientError> {
    let (device, sync_dir) = rime_installation(rime_dir)?;
    push(client, &device, &sync_dir, mozc_db, Some(rime_dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::{Arc, Mutex},
        time::Duration,
    };

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/sync-client-{name}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn start_server(data: &Path) -> sebtype_sync::ServerHandle {
        sebtype_sync::add_user(data, "alice", "made-up-pass").unwrap();
        let mut opts = sebtype_sync::ServerOptions::new(data.to_path_buf());
        opts.port = 0;
        opts.auth_fail_delay = Duration::ZERO;
        opts.quiet = true;
        sebtype_sync::ServerHandle::start(opts).unwrap()
    }

    fn make_rime_dir(parent: &Path, device: &str) -> PathBuf {
        let d = parent.join(format!("rime-{device}"));
        fs::create_dir_all(d.join("sync").join(device)).unwrap();
        fs::write(
            d.join("installation.yaml"),
            format!("installation_id: \"{device}\"\nrime_version: 1.16.1\n"),
        )
        .unwrap();
        fs::write(
            d.join("sync").join(device).join("rime_ice.userdb.txt"),
            format!("made up word of {device}\n"),
        )
        .unwrap();
        d
    }

    #[test]
    fn pc_client_syncs_two_devices() {
        let root = temp_dir("two-devices");
        let server = start_server(&root.join("server"));
        let client = Client::new(&server.url(), "alice", "made-up-pass");

        let d1 = make_rime_dir(&root, "pc-0001");
        let d2 = make_rime_dir(&root, "phone-0002");

        for d in [&d1, &d2] {
            let (dev, sync_dir) = rime_installation(d).unwrap();
            assert_eq!(push(&client, &dev, &sync_dir, None, None).unwrap(), 1);
            assert_eq!(push(&client, &dev, &sync_dir, None, None).unwrap(), 0);
        }

        let (dev, sync_dir) = rime_installation(&d1).unwrap();
        assert_eq!(
            pull(&client, &dev, &sync_dir, None, None).unwrap(),
            PullCounts {
                files: 1,
                mozc_words: 0,
                rime_words: 0,
                learned: 0,
            }
        );
        assert_eq!(
            fs::read_to_string(sync_dir.join("phone-0002/rime_ice.userdb.txt")).unwrap(),
            "made up word of phone-0002\n"
        );
        assert_eq!(
            pull(&client, &dev, &sync_dir, None, None).unwrap(),
            PullCounts::default()
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn check_tells_the_login_from_the_address_and_follows_no_redirects() {
        let root = temp_dir("check");
        let server = start_server(&root.join("server"));

        assert_eq!(
            check(&Client::new(&server.url(), "alice", "made-up-pass").with_max_time(5)),
            Check::Connected
        );
        assert_eq!(
            check(&Client::new(&server.url(), "alice", "wrong").with_max_time(5)),
            Check::LoginFailed
        );

        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let nobody = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        assert_eq!(
            check(&Client::new(&nobody, "alice", "made-up-pass").with_max_time(5)),
            Check::Unreachable
        );

        // Redirecting non-SebType server: must return NotSebType and never follow the redirect.
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let other_url = format!("http://{}", other.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_bg = Arc::clone(&seen);
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = other.accept() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok() {
                    if let Some(path) = line.split_whitespace().nth(1) {
                        seen_bg.lock().unwrap().push(path.to_string());
                    }
                }
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        assert_eq!(
            check(&Client::new(&other_url, "alice", "made-up-pass").with_max_time(5)),
            Check::NotSebType
        );
        let _ = handle.join();
        assert_eq!(*seen.lock().unwrap(), vec!["/v1/files".to_string()]);

        // Non-JSON 200 OK server: NotSebType.
        let html = TcpListener::bind("127.0.0.1:0").unwrap();
        let html_url = format!("http://{}", html.local_addr().unwrap());
        let html_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = html.accept() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n<html></html>",
                );
            }
        });
        assert_eq!(
            check(&Client::new(&html_url, "alice", "made-up-pass").with_max_time(5)),
            Check::NotSebType
        );
        let _ = html_handle.join();

        // Untrusted TLS / broken TLS handshake -> Check::Tls (simulated via mock transport and
        // verified against curl TLS exit-code classification).
        assert!(is_curl_tls_exit_code(60));
        assert!(is_curl_tls_exit_code(35));
        assert!(!is_curl_tls_exit_code(7));
        struct TlsFailTransport;
        impl HttpTransport for TlsFailTransport {
            fn request(
                &self,
                _method: &str,
                _path: &str,
                _body: Option<&[u8]>,
            ) -> Result<HttpResponse, TransportError> {
                Err(TransportError::Tls("self-signed certificate".into()))
            }
        }
        assert_eq!(check(&Client::with_transport(TlsFailTransport)), Check::Tls);

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mozc_dictionary_syncs_and_a_deleted_word_stays_deleted() {
        let root = temp_dir("mozc-sync");
        let server = start_server(&root.join("server"));
        let client = Client::new(&server.url(), "alice", "made-up-pass");

        let rime_dir = make_rime_dir(&root, "pc-0003");
        let (device, sync_dir) = rime_installation(&rime_dir).unwrap();
        let db = root.join("mozc/user_dictionary.db");

        let entry = |reading: &str, word: &str, extra: &[u8]| {
            let mut inner = proto::bytes_field(1, reading.as_bytes());
            inner.extend(proto::bytes_field(2, word.as_bytes()));
            inner.extend_from_slice(extra);
            proto::bytes_field(4, &inner)
        };

        let mut mine = proto::varint_field(1, 7);
        mine.extend(proto::bytes_field(3, "ユーザー辞書 1".as_bytes()));
        let mut extra = proto::varint_field(5, 8);
        extra.extend(proto::bytes_field(4, b"made up"));
        mine.extend(entry("もふりん", "モフリン堂", &extra));
        mine.extend(entry("けした", "消した語", &proto::varint_field(10, 1)));
        mine.extend(entry("じどう", "自動語", &proto::varint_field(11, 1)));

        let mut off = proto::varint_field(1, 9);
        off.extend(proto::varint_field(2, 0));
        off.extend(entry("むこう", "無効語", &[]));

        let mut initial = proto::varint_field(1, 1);
        initial.extend(proto::bytes_field(2, &mine));
        initial.extend(proto::bytes_field(2, &off));
        write_file_atomic(&db, &initial).unwrap();

        assert_eq!(
            push(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            2
        );
        let uploaded = client
            .request("GET", "/v1/files/pc-0003/mozc_dictionary.txt", None)
            .unwrap();
        assert_eq!(
            String::from_utf8(uploaded).unwrap(),
            "もふりん\tモフリン堂\t組織\tmade up\n"
        );

        let phone = "ぷるもに\tプルモニ語\t名詞\nぴよぽん\tピヨポン丸\t品詞なし\n";
        client
            .request(
                "PUT",
                "/v1/files/phone-0004/mozc_dictionary.txt",
                Some(phone.as_bytes()),
            )
            .unwrap();
        client
            .request(
                "PUT",
                "/v1/files/phone-0004/userdictionary.json",
                Some(b"[]"),
            )
            .unwrap();

        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts {
                files: 1,
                mozc_words: 2,
                rime_words: 0,
                learned: 0,
            }
        );
        let words = mozc_words(&fs::read(&db).unwrap()).unwrap();
        assert!(words.contains(&("ぴよぽん".into(), "ピヨポン丸".into(), 0, "".into())));
        assert!(words.contains(&("ぷるもに".into(), "プルモニ語".into(), 1, "".into())));
        assert!(root
            .join("mozc/user_dictionary.db.sebtype-backup")
            .is_file());

        // Deleted on the PC (its own dictionaries kept as they were), then the phone adds a word.
        let mut reset = proto::bytes_field(2, &mine);
        reset.extend(proto::bytes_field(2, &off));
        write_file_atomic(&db, &reset).unwrap();
        let phone2 = format!("{phone}ぐるみん\tグルミン\t人名\n");
        client
            .request(
                "PUT",
                "/v1/files/phone-0004/mozc_dictionary.txt",
                Some(phone2.as_bytes()),
            )
            .unwrap();
        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts {
                files: 1,
                mozc_words: 1,
                rime_words: 0,
                learned: 0,
            }
        );
        let stored = fs::read(&db).unwrap();
        let mut got_words: Vec<String> = mozc_words(&stored)
            .unwrap()
            .into_iter()
            .map(|(_, w, _, _)| w)
            .collect();
        got_words.sort();
        assert_eq!(got_words, vec!["グルミン", "モフリン堂"]);
        assert!(stored.starts_with(&reset));

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn learned_conversions_sync_as_each_devices_record() {
        let root = temp_dir("learned-sync");
        let server = start_server(&root.join("server"));
        let client = Client::new(&server.url(), "alice", "made-up-pass");

        let rime_dir = make_rime_dir(&root, "pc-0009");
        let (device, sync_dir) = rime_installation(&rime_dir).unwrap();
        let mozc = root.join("mozc");
        fs::create_dir_all(&mozc).unwrap();
        let db = mozc.join("user_dictionary.db");
        let mine = "# SebType mozc_learned 1\nもふしゃ\t模符社\t100\n".as_bytes();
        fs::write(mozc.join(LEARNED_FILE), mine).unwrap();

        assert_eq!(
            push(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            3
        );
        assert_eq!(
            client
                .request("GET", "/v1/files/pc-0009/mozc_learned.txt", None)
                .unwrap(),
            mine
        );
        assert_eq!(
            push(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            0
        );

        let phone = "# SebType mozc_learned 1\nぷるしゃ\t普留社\t90\n".as_bytes();
        client
            .request("PUT", "/v1/files/phone-0010/mozc_learned.txt", Some(phone))
            .unwrap();
        assert_eq!(
            pull(&client, &device, &sync_dir, None, None).unwrap(),
            PullCounts::default()
        );
        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts {
                files: 1,
                mozc_words: 0,
                rime_words: 0,
                learned: 1,
            }
        );
        assert_eq!(
            fs::read(mozc.join(LEARNED_DIR).join("phone-0010.txt")).unwrap(),
            phone
        );
        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts::default()
        );

        // One past MAX_LEARNED isn't downloaded at all.
        let mut big = b"# SebType mozc_learned 1\n".to_vec();
        big.extend(std::iter::repeat_n(b'x', MAX_LEARNED as usize));
        client
            .request("PUT", "/v1/files/phone-0011/mozc_learned.txt", Some(&big))
            .unwrap();
        assert_eq!(
            pull(&client, &device, &sync_dir, Some(&db), None).unwrap(),
            PullCounts::default()
        );
        assert!(!mozc.join(LEARNED_DIR).join("phone-0011.txt").exists());

        // Old server from before #409 rejects mozc_learned.txt with 404: push still succeeds.
        let mut updated = mine.to_vec();
        updated.extend_from_slice("もふしゃ\t模府社\t200\n".as_bytes());
        fs::write(mozc.join(LEARNED_FILE), &updated).unwrap();
        struct Pre409Transport(CurlTransport);
        impl HttpTransport for Pre409Transport {
            fn request(
                &self,
                method: &str,
                path: &str,
                body: Option<&[u8]>,
            ) -> Result<HttpResponse, TransportError> {
                if method == "PUT" && path.ends_with(LEARNED_FILE) {
                    return Ok(HttpResponse {
                        status: 404,
                        body: b"not found\n".to_vec(),
                    });
                }
                self.0.request(method, path, body)
            }
        }
        let pre409 = Client::with_transport(Pre409Transport(CurlTransport::new(
            &server.url(),
            "alice",
            "made-up-pass",
        )));
        assert_eq!(
            push(&pre409, &device, &sync_dir, Some(&db), None).unwrap(),
            0
        );
        assert_eq!(
            client
                .request("GET", "/v1/files/pc-0009/mozc_learned.txt", None)
                .unwrap(),
            mine
        );

        // Rime's installation made anew, Mozc's folder kept: old ID in mozc_learned.own is not pulled.
        let rime_new = make_rime_dir(&root, "pc-0012");
        let (dev2, sync2) = rime_installation(&rime_new).unwrap();
        assert_eq!(
            pull(&client, &dev2, &sync2, Some(&db), None)
                .unwrap()
                .learned,
            0
        );
        assert!(!mozc.join(LEARNED_DIR).join("pc-0009.txt").exists());
        push(&client, &dev2, &sync2, Some(&db), None).unwrap();
        assert_eq!(
            fs::read_to_string(mozc.join(OWN_LEARNED)).unwrap(),
            "pc-0009\npc-0012\n"
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deletions_and_edits_sync_between_two_pcs() {
        let root = temp_dir("two-pcs");
        let server = start_server(&root.join("server"));
        let client = Client::new(&server.url(), "alice", "made-up-pass");

        let da = make_rime_dir(&root, "pc-a");
        let db_dir = make_rime_dir(&root, "pc-b");
        let (dev_a, sync_a) = rime_installation(&da).unwrap();
        let (dev_b, sync_b) = rime_installation(&db_dir).unwrap();
        let db_a = da.join("user_dictionary.db");
        let db_b = db_dir.join("user_dictionary.db");

        let edit = |db_path: &Path, add: &[WordTuple], remove: &[Key]| {
            let cur = read_mozc(db_path).unwrap().unwrap_or_default();
            let rm: HashSet<Key> = remove.iter().cloned().collect();
            let cur = mozc_remove(&cur, &rm).unwrap();
            let cur = mozc_add(&cur, add).unwrap();
            write_file_atomic(db_path, &cur).unwrap();
        };
        let sync_pc = |dev: &str, sync_dir: &Path, db_path: &Path| -> Vec<String> {
            pull(&client, dev, sync_dir, Some(db_path), None).unwrap();
            push(&client, dev, sync_dir, Some(db_path), None).unwrap();
            let mut words: Vec<String> = mozc_words(&fs::read(db_path).unwrap())
                .unwrap()
                .into_iter()
                .map(|(_, w, _, _)| w)
                .collect();
            words.sort();
            words
        };

        edit(
            &db_a,
            &[("ぷにょ".into(), "プニョ島".into(), 9, "".into())],
            &[],
        );
        edit(
            &db_b,
            &[("もちょ".into(), "モチョ".into(), 1, "".into())],
            &[],
        );
        sync_pc(&dev_a, &sync_a, &db_a);
        sync_pc(&dev_b, &sync_b, &db_b);
        assert_eq!(sync_pc(&dev_a, &sync_a, &db_a), vec!["プニョ島", "モチョ"]);
        assert_eq!(sync_pc(&dev_b, &sync_b, &db_b), vec!["プニョ島", "モチョ"]);
        assert!(fs::read(&db_b)
            .unwrap()
            .windows(DICTIONARY.len())
            .any(|w| w == DICTIONARY.as_bytes()));

        edit(&db_a, &[], &[("もちょ".into(), "モチョ".into())]);
        sync_pc(&dev_a, &sync_a, &db_a);
        assert_eq!(sync_pc(&dev_b, &sync_b, &db_b), vec!["プニョ島"]);
        assert_eq!(sync_pc(&dev_a, &sync_a, &db_a), vec!["プニョ島"]);

        edit(
            &db_b,
            &[("もちょ".into(), "モチョ".into(), 5, "".into())],
            &[],
        );
        sync_pc(&dev_b, &sync_b, &db_b);
        assert_eq!(sync_pc(&dev_a, &sync_a, &db_a), vec!["プニョ島", "モチョ"]);
        assert!(mozc_words(&fs::read(&db_a).unwrap()).unwrap().contains(&(
            "もちょ".into(),
            "モチョ".into(),
            5,
            "".into()
        )));

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn newest_change_wins_and_tie_prefers_addition() {
        let word = Entry::new("ぴぴ", "ピピ丸", 1, "", 10, false);
        let mut start = BTreeMap::new();
        start.insert(word.key(), word.clone());

        let device = |change: Option<usize>, now: u64| match change {
            None => stamp(Some(&start), Some(&[]), now),
            Some(pos) => stamp(
                Some(&start),
                Some(&[("ぴぴ".into(), "ピピ丸".into(), pos, "".into())]),
                now,
            ),
        };

        let cases = [
            (
                None,
                Some(5),
                Entry::new("ぴぴ", "ピピ丸", 5, "", 30, false),
            ),
            (
                Some(5),
                None,
                Entry::new("ぴぴ", "ピピ丸", NOUN, "", 30, true),
            ),
            (
                Some(5),
                Some(9),
                Entry::new("ぴぴ", "ピピ丸", 9, "", 30, false),
            ),
        ];
        for (first, second, winner) in cases {
            let one = device(first, 20);
            let two = device(second, 30);
            for (own_in, other) in [(&one, &two), (&two, &one)] {
                let mut own = own_in.clone();
                merge(
                    &mut own,
                    &format_entries(other),
                    Some(&format_entries(&start)),
                );
                assert_eq!(own[&word.key()], winner);
            }
        }

        let first = stamp(
            None,
            Some(&[("ぴぴ".into(), "ピピ丸".into(), 1, "".into())]),
            20,
        );
        let mut gone = BTreeMap::new();
        gone.insert(word.key(), Entry::new("ぴぴ", "ピピ丸", 1, "", 20, true));
        assert!(merge(&mut gone, &format_entries(&first), None).is_empty());

        let mut tie = BTreeMap::new();
        tie.insert(word.key(), Entry::new("ぴぴ", "ピピ丸", 1, "", 20, false));
        assert_eq!(merge(&mut gone, &format_entries(&tie), None).len(), 1);
    }

    #[test]
    fn deletion_of_unknown_word_is_kept_and_edit_keeps_comment() {
        let root = temp_dir("keep-del");
        let db = root.join("user_dictionary.db");
        let own = root.join("own.txt");

        write_file_atomic(
            &db,
            &mozc_add(b"", &[("もふ".into(), "モフ".into(), 1, "".into())]).unwrap(),
        )
        .unwrap();
        own_mozc(&db, &own, Some(1)).unwrap();
        mozc_take_in(
            &db,
            &own,
            "#-\tぴぴ\tピピ\t\t\t20\n".as_bytes(),
            None,
            Some(30),
        )
        .unwrap();
        mozc_take_in(
            &db,
            &own,
            "ぴぴ\tピピ\t名詞\t\t10\n".as_bytes(),
            None,
            Some(40),
        )
        .unwrap();
        let words: Vec<String> = mozc_words(&fs::read(&db).unwrap())
            .unwrap()
            .into_iter()
            .map(|(_, w, _, _)| w)
            .collect();
        assert_eq!(words, vec!["モフ"]);

        // Edit preserves local comment when incoming edit has no comment.
        let db2 = root.join("user_dictionary2.db");
        let own2 = root.join("own2.txt");
        let mut e = proto::bytes_field(1, "もふ".as_bytes());
        e.extend(proto::bytes_field(2, "モフ".as_bytes()));
        e.extend(proto::varint_field(5, 1));
        e.extend(proto::bytes_field(4, b"made up"));
        let mut d = proto::bytes_field(3, DICTIONARY.as_bytes());
        d.extend(proto::bytes_field(4, &e));
        write_file_atomic(&db2, &proto::bytes_field(2, &d)).unwrap();
        own_mozc(&db2, &own2, Some(1)).unwrap();
        mozc_take_in(
            &db2,
            &own2,
            "もふ\tモフ\t人名\t\t50\n".as_bytes(),
            None,
            Some(100),
        )
        .unwrap();
        assert_eq!(
            mozc_words(&fs::read(&db2).unwrap()).unwrap(),
            vec![("もふ".into(), "モフ".into(), 5, "made up".into())]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn change_after_future_dated_entry_still_wins() {
        let mut ahead = BTreeMap::new();
        let key = ("ぴぴ".to_string(), "ピピ".to_string());
        ahead.insert(key.clone(), Entry::new("ぴぴ", "ピピ", 1, "", 1000, false));
        assert_eq!(stamp(Some(&ahead), Some(&[]), 50)[&key].time, 1001);
        assert_eq!(
            stamp(
                Some(&ahead),
                Some(&[("ぴぴ".into(), "ピピ".into(), 5, "".into())]),
                50
            )[&key]
                .time,
            1001
        );
        assert_eq!(
            stamp(
                Some(&ahead),
                Some(&[("ぴぴ".into(), "ピピ".into(), 1, "".into())]),
                50
            ),
            ahead
        );
    }

    #[test]
    fn chinese_my_words_sync_between_two_pcs_and_pre_272_migration() {
        let root = temp_dir("zh-sync");
        let server = start_server(&root.join("server"));
        let client = Client::new(&server.url(), "alice", "made-up-pass");

        let da = make_rime_dir(&root, "zh-a");
        let db = make_rime_dir(&root, "zh-b");
        let shipped = "# rime-ice made up\n你好\tnihao\t1\n";
        fs::write(da.join(PHRASES), shipped).unwrap();
        fs::write(db.join(PHRASES), shipped).unwrap();

        let (dev_a, sync_a) = rime_installation(&da).unwrap();
        let (dev_b, sync_b) = rime_installation(&db).unwrap();

        let edit = |dir: &Path, words: &[(&str, &str)]| {
            let have: HashSet<Key> = rime_words(dir)
                .unwrap()
                .unwrap_or_default()
                .into_iter()
                .map(|(p, w, _, _)| (p, w))
                .collect();
            let add: Vec<Key> = words
                .iter()
                .map(|(p, w)| (p.to_string(), w.to_string()))
                .collect();
            save_rime_words(dir, &add, &have).unwrap();
        };
        let sync_pc = |dir: &Path, dev: &str, sync_dir: &Path| -> Vec<String> {
            pull(&client, dev, sync_dir, None, Some(dir)).unwrap();
            push(&client, dev, sync_dir, None, Some(dir)).unwrap();
            let mut words: Vec<String> = rime_words(dir)
                .unwrap()
                .unwrap_or_default()
                .into_iter()
                .map(|(_, w, _, _)| w)
                .collect();
            words.sort();
            words
        };

        assert_eq!(sync_pc(&da, &dev_a, &sync_a), Vec::<String>::new());
        edit(&da, &[("pumoli", "噗莫里")]);
        edit(&db, &[("gulaxi", "咕拉西")]);
        sync_pc(&da, &dev_a, &sync_a);
        sync_pc(&db, &dev_b, &sync_b);
        assert_eq!(sync_pc(&da, &dev_a, &sync_a), vec!["咕拉西", "噗莫里"]);
        assert_eq!(sync_pc(&db, &dev_b, &sync_b), vec!["咕拉西", "噗莫里"]);
        assert!(fs::read_to_string(db.join(PHRASES))
            .unwrap()
            .starts_with(&format!("{shipped}{MARKER}\n")));

        edit(&da, &[("pumoli", "噗莫里")]);
        sync_pc(&da, &dev_a, &sync_a);
        assert_eq!(sync_pc(&db, &dev_b, &sync_b), vec!["噗莫里"]);
        assert_eq!(sync_pc(&da, &dev_a, &sync_a), vec!["噗莫里"]);

        edit(&db, &[("pumoli", "噗莫里"), ("gulaxi", "咕拉西")]);
        sync_pc(&db, &dev_b, &sync_b);
        assert_eq!(sync_pc(&da, &dev_a, &sync_a), vec!["咕拉西", "噗莫里"]);
        assert!(client
            .request("GET", &format!("/v1/files/zh-a/{ZH_FILE}"), None)
            .is_ok());

        // Pre-#272 migration + interrupted first sync cut off after one device.
        client.delete_all().unwrap();
        let df = make_rime_dir(&root, "zh-f");
        let (dev_f, sync_f) = rime_installation(&df).unwrap();
        for (peer, line) in [("zh-g", "pumoli\t噗莫里"), ("zh-h", "gulaxi\t咕拉西")] {
            let body = format!("{line}\t名詞\n");
            client
                .request(
                    "PUT",
                    &format!("/v1/files/{peer}/{ZH_FILE}"),
                    Some(body.as_bytes()),
                )
                .unwrap();
            write_file_atomic(&sync_f.join(peer).join(ZH_FILE), body.as_bytes()).unwrap();
        }
        struct CutOffTransport(CurlTransport);
        impl HttpTransport for CutOffTransport {
            fn request(
                &self,
                method: &str,
                path: &str,
                body: Option<&[u8]>,
            ) -> Result<HttpResponse, TransportError> {
                if path.ends_with(&format!("zh-h/{ZH_FILE}")) {
                    return Err(TransportError::Network("made-up network failure".into()));
                }
                self.0.request(method, path, body)
            }
        }
        let cut_off = Client::with_transport(CutOffTransport(CurlTransport::new(
            &server.url(),
            "alice",
            "made-up-pass",
        )));
        assert!(pull(&cut_off, &dev_f, &sync_f, None, Some(&df)).is_err());
        assert_eq!(
            rime_words(&df)
                .unwrap()
                .unwrap()
                .into_iter()
                .map(|(_, w, _, _)| w)
                .collect::<Vec<_>>(),
            vec!["噗莫里"]
        );
        pull(&client, &dev_f, &sync_f, None, Some(&df)).unwrap();
        let mut after: Vec<String> = rime_words(&df)
            .unwrap()
            .unwrap()
            .into_iter()
            .map(|(_, w, _, _)| w)
            .collect();
        after.sort();
        assert_eq!(after, vec!["咕拉西", "噗莫里"]);

        // Other rows (weights and comments) stay untouched; future clock skew & missing file handled.
        let di = make_rime_dir(&root, "zh-i");
        let rows = format!("# made up\n{MARKER}\n咕拉西\tgulaxi\t100\n# a made-up note\n");
        fs::write(di.join(PHRASES), &rows).unwrap();
        let own_i = di.join("own.txt");
        own_file(&own_i, rime_words(&di).unwrap().as_deref(), Some(1)).unwrap();
        rime_take_in(
            &di,
            &own_i,
            "pumoli\t噗莫里\t名詞\t\t50\n".as_bytes(),
            None,
            Some(60),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(di.join(PHRASES)).unwrap(),
            format!("{rows}噗莫里\tpumoli\n")
        );

        let de = make_rime_dir(&root, "zh-e");
        let own_e = de.join("own.txt");
        assert!(rime_words(&de).unwrap().is_none());
        let ahead = "pumoli\t噗莫里\t名詞\t\t5000\n".as_bytes();
        assert_eq!(
            rime_take_in(&de, &own_e, ahead, None, Some(100)).unwrap(),
            1
        );
        let gone: HashSet<Key> = [("pumoli".into(), "噗莫里".into())].into_iter().collect();
        save_rime_words(&de, &[], &gone).unwrap();
        let own_entries = own_file(&own_e, rime_words(&de).unwrap().as_deref(), Some(200)).unwrap();
        let k = ("pumoli".to_string(), "噗莫里".to_string());
        assert_eq!(own_entries[&k].time, 5001);
        assert!(own_entries[&k].deleted);
        assert_eq!(
            rime_take_in(&de, &own_e, ahead, None, Some(300)).unwrap(),
            0
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn old_clients_wire_compatibility() {
        let mut init = BTreeMap::new();
        init.insert(
            ("ぴぴ".into(), "ピピ丸".into()),
            Entry::new("ぴぴ", "ピピ丸", 1, "", 0, false),
        );
        init.insert(
            ("もふ".into(), "モフ".into()),
            Entry::new("もふ", "モフ", 1, "", 0, false),
        );
        let stamped = stamp(
            Some(&init),
            Some(&[("ぴぴ".into(), "ピピ丸".into(), 5, "made up".into())]),
            1234,
        );
        let new = String::from_utf8(format_entries(&stamped)).unwrap();
        assert_eq!(
            new,
            "#-\tもふ\tモフ\t\t\t1234\nぴぴ\tピピ丸\t人名\tmade up\t1234\n"
        );

        let mut own = BTreeMap::new();
        own.insert(
            ("もふ".into(), "モフ".into()),
            Entry::new("もふ", "モフ", 1, "", 50, true),
        );
        let before = "\u{feff}もふ\tモフ\t名詞\n".as_bytes();
        let after = "もふ\tモフ\t名詞\nぐる\tグル\t名詞\tPC\n".as_bytes();
        let changes = merge(&mut own, after, Some(before));
        assert_eq!(
            changes.iter().map(Entry::key).collect::<Vec<_>>(),
            vec![("ぐる".into(), "グル".into())]
        );
        assert!(own[&("もふ".into(), "モフ".into())].deleted);
        assert!(merge(&mut own, b"", Some(after)).is_empty());
    }

    #[test]
    fn check_classifies_live_untrusted_https_cert_as_tls() {
        let root = temp_dir("live-tls");
        let cert = root.join("cert.pem");
        let key = root.join("key.pem");
        let ok = Command::new("openssl")
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=127.0.0.1",
                "-addext",
                "subjectAltName=IP:127.0.0.1",
                "-keyout",
            ])
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let data = root.join("server");
        sebtype_sync::add_user(&data, "alice", "made-up-pass").unwrap();
        let tls = sebtype_sync::load_tls_config(&cert, &key).unwrap();
        let mut opts = sebtype_sync::ServerOptions::new(data);
        opts.port = 0;
        opts.tls = Some(tls);
        opts.auth_fail_delay = Duration::ZERO;
        opts.quiet = true;
        let server = sebtype_sync::ServerHandle::start(opts).unwrap();

        assert_eq!(
            check(&Client::new(&server.url(), "alice", "made-up-pass").with_max_time(5)),
            Check::Tls
        );
        server.shutdown();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn curl_transport_routes_through_injected_system_proxy() {
        // Minimal local HTTP forward proxy accepting an absolute-form GET and replying with a
        // SebType /v1/files JSON response, proving sync requests honor proxy::ProxyDecision::UseSystem.
        let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let seen_req = Arc::new(Mutex::new(String::new()));
        let seen_bg = Arc::clone(&seen_req);
        let handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = proxy_listener.accept() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok() {
                    *seen_bg.lock().unwrap() = line.trim().to_string();
                }
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let body = b"{\"files\":[]}";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let transport = CurlTransport::new("http://sync.invalid", "alice", "made-up-pass")
            .with_max_time(5)
            .with_proxy_decision(proxy::ProxyDecision::UseSystem(proxy::ResolvedProxy {
                proxy_url: Some(format!("http://{proxy_addr}")),
                no_proxy: None,
            }));
        let client = Client::with_transport(transport);
        assert_eq!(check(&client), Check::Connected);
        let _ = handle.join();
        assert!(
            seen_req
                .lock()
                .unwrap()
                .starts_with("GET http://sync.invalid/v1/files HTTP/"),
            "proxy saw: {:?}",
            *seen_req.lock().unwrap()
        );
    }

    #[test]
    fn push_propagates_non_not_found_local_io_errors() {
        struct EmptyListTransport;
        impl HttpTransport for EmptyListTransport {
            fn request(
                &self,
                method: &str,
                path: &str,
                _body: Option<&[u8]>,
            ) -> Result<HttpResponse, TransportError> {
                if method == "GET" && path == "/v1/files" {
                    return Ok(HttpResponse {
                        status: 200,
                        body: b"{\"files\":[]}".to_vec(),
                    });
                }
                Ok(HttpResponse {
                    status: 204,
                    body: Vec::new(),
                })
            }
        }

        let root = temp_dir("push-io-err");
        let client = Client::with_transport(EmptyListTransport);

        // 1. Device sync folder is a regular file instead of a directory -> read_dir fails (non-NotFound).
        let sync_bad = root.join("sync-bad");
        fs::create_dir_all(&sync_bad).unwrap();
        fs::write(sync_bad.join("pc-err"), b"not a directory").unwrap();
        assert!(matches!(
            push(&client, "pc-err", &sync_bad, None, None),
            Err(ClientError::Io(_))
        ));

        // 2. mozc_learned.txt exists as a directory -> fs::read fails (non-NotFound).
        let sync_ok = root.join("sync-ok");
        fs::create_dir_all(sync_ok.join("pc-ok")).unwrap();
        let mozc_dir = root.join("mozc-bad");
        fs::create_dir_all(mozc_dir.join(LEARNED_FILE)).unwrap();
        let db = mozc_dir.join("user_dictionary.db");
        assert!(matches!(
            push(&client, "pc-ok", &sync_ok, Some(&db), None),
            Err(ClientError::Io(_))
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn curl_transport_rejects_unvalidated_saved_server_urls() {
        for bad in [
            "http://127.0.0.1:80@evil.com",
            "http://example.com",
            "https://user:pass@sync.example.com",
            "http://127.0.0.1:0",
        ] {
            let client = Client::new(bad, "alice", "secret-pass");
            assert_eq!(check(&client), Check::Unreachable, "{bad}");
        }
    }
}
