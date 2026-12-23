//! SebType self-hosted sync server (#12, #14, #870): stores each user's per-device sync files
//! (`*.userdb.txt`, `mozc_dictionary.txt`, `userdictionary.json`, `mozc_learned.txt`) and crash
//! reports (`crashes/<user>/`) behind HTTP Basic authentication with scrypt-hashed passwords in
//! `users.json`.

use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

pub const MOZC_FILE: &str = "mozc_dictionary.txt";
pub const WORDS_FILE: &str = "userdictionary.json";
pub const ZH_FILE: &str = "zh_my_words.userdb.txt";
pub const LEARNED_FILE: &str = "mozc_learned.txt";

/// A userdb snapshot of years of typing is a few MB.
pub const MAX_FILE: usize = 64 << 20;
/// A crash report is a stack trace and 200 log lines, a few dozen KB.
pub const MAX_CRASH: usize = 256 << 10;

const SCRYPT_LOG_N: u8 = 14; // 1 << 14 = 16384
const SCRYPT_N: u32 = 1 << SCRYPT_LOG_N;
const SCRYPT_R: u32 = 8;
const SCRYPT_P: u32 = 1;
const SCRYPT_DKLEN: usize = 32;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 128;
pub const DEFAULT_MAX_CONNECTIONS: usize = 64;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

// --- Validation ---

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

/// Users and devices (Rime's IDs are UUIDs): `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`.
pub fn is_valid_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..].iter().all(|&b| is_ident_char(b))
}

/// Rime snapshot file name: `[A-Za-z0-9][A-Za-z0-9._-]{0,99}\.userdb\.txt`.
pub fn is_rime_file(s: &str) -> bool {
    let Some(stem) = s.strip_suffix(".userdb.txt") else {
        return false;
    };
    let bytes = stem.as_bytes();
    (1..=100).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..].iter().all(|&b| is_ident_char(b))
}

/// Whether a file name is one the server keeps in `files/<user>/<device>/`.
pub fn is_synced_file(name: &str) -> bool {
    is_rime_file(name) || matches!(name, MOZC_FILE | WORDS_FILE | LEARNED_FILE)
}

/// Phone crash report name (#33): `crash-\d{8}-\d{6}-[0-9a-f]{6}\.txt`.
pub fn is_crash_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    // "crash-" (6) + 8 digits + "-" (1) + 6 digits + "-" (1) + 6 hex + ".txt" (4) = 32 bytes
    if bytes.len() != 32 {
        return false;
    }
    &bytes[0..6] == b"crash-"
        && bytes[6..14].iter().all(u8::is_ascii_digit)
        && bytes[14] == b'-'
        && bytes[15..21].iter().all(u8::is_ascii_digit)
        && bytes[21] == b'-'
        && bytes[22..28]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        && &bytes[28..32] == b".txt"
}

// --- Encoding helpers ---

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = hex_val(pair[0])?;
        let lo = hex_val(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Strict RFC 4648 base64 decoder (matching Python's `base64.b64decode(..., validate=True)`).
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (idx + 1) * 4 == bytes.len();
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' || (b & 0x0f) != 0 {
                return None;
            }
            out.push((a << 2) | (b >> 4));
        } else if chunk[3] == b'=' {
            if !is_last {
                return None;
            }
            let c = val(chunk[2])?;
            if (c & 0x03) != 0 {
                return None;
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        } else {
            let c = val(chunk[2])?;
            let d = val(chunk[3])?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
            out.push((c << 6) | d);
        }
    }
    Some(out)
}

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

// --- Users ---

/// Hashes `password` with scrypt (`n=16384, r=8, p=1, dklen=32`) in the exact format of
/// `users.json` (`scrypt$<n>$<r>$<p>$<salt_hex>$<digest_hex>`).
pub fn hash_password(password: &str) -> io::Result<String> {
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).map_err(|e| io::Error::other(e.to_string()))?;
    let params = scrypt::Params::new(SCRYPT_LOG_N, SCRYPT_R, SCRYPT_P, SCRYPT_DKLEN)
        .map_err(|e| io::Error::other(e.to_string()))?;
    let mut digest = [0u8; SCRYPT_DKLEN];
    scrypt::scrypt(password.as_bytes(), &salt, &params, &mut digest)
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(format!(
        "scrypt${SCRYPT_N}${SCRYPT_R}${SCRYPT_P}${}${}",
        hex_encode(&salt),
        hex_encode(&digest)
    ))
}

/// Verifies `password` against a stored `scrypt$...` entry in constant time.
pub fn check_password(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 6 || parts[0] != "scrypt" {
        return false;
    }
    let Ok(n) = parts[1].parse::<u32>() else {
        return false;
    };
    if n < 2 || !n.is_power_of_two() {
        return false;
    }
    let log_n = n.trailing_zeros() as u8;
    let (Ok(r), Ok(p)) = (parts[2].parse::<u32>(), parts[3].parse::<u32>()) else {
        return false;
    };
    let (Some(salt), Some(expected)) = (hex_decode(parts[4]), hex_decode(parts[5])) else {
        return false;
    };
    if expected.is_empty() {
        return false;
    }
    let Ok(params) = scrypt::Params::new(log_n, r, p, expected.len()) else {
        return false;
    };
    let mut got = vec![0u8; expected.len()];
    if scrypt::scrypt(password.as_bytes(), &salt, &params, &mut got).is_err() {
        return false;
    }
    constant_time_eq(&got, &expected)
}

pub fn load_users(data: &Path) -> io::Result<BTreeMap<String, String>> {
    match fs::read_to_string(data.join("users.json")) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e),
    }
}

fn write_atomic_private(dir: &Path, prefix: &str, target: &Path, body: &[u8]) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{prefix}{pid}-{seq}.tmp"));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        match opts.open(&tmp) {
            Ok(mut file) => {
                let res = file.write_all(body).and_then(|()| file.sync_all());
                drop(file);
                if let Err(e) = res {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
                if let Err(e) = fs::rename(&tmp, target) {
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

pub fn save_users(data: &Path, users: &BTreeMap<String, String>) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(users)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_atomic_private(data, ".users-", &data.join("users.json"), &json)
}

pub fn add_user(data: &Path, name: &str, password: &str) -> Result<(), String> {
    if !is_valid_name(name) {
        return Err("a name is letters, digits, '.', '_' and '-', at most 64".into());
    }
    if password.chars().count() < 8 {
        return Err("the password needs at least 8 characters".into());
    }
    let mut users = load_users(data).map_err(|e| e.to_string())?;
    let hash = hash_password(password).map_err(|e| e.to_string())?;
    users.insert(name.to_string(), hash);
    save_users(data, &users).map_err(|e| e.to_string())
}

pub fn del_user(data: &Path, name: &str) -> Result<(), String> {
    if !is_valid_name(name) {
        return Err("a name is letters, digits, '.', '_' and '-', at most 64".into());
    }
    let mut users = load_users(data).map_err(|e| e.to_string())?;
    users.remove(name);
    for kind in ["files", "crashes"] {
        let dir = data.join(kind).join(name);
        if let Err(e) = fs::remove_dir_all(&dir) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(e.to_string());
            }
        }
    }
    save_users(data, &users).map_err(|e| e.to_string())
}

// --- TLS ---

pub fn load_tls_config(cert_path: &Path, key_path: &Path) -> io::Result<Arc<rustls::ServerConfig>> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("TLS cert: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("TLS cert: {e}")))?;
    if certs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TLS cert file contained no certificates",
        ));
    }
    let key = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("TLS key: {e}")))?;
    #[allow(deprecated)] // ring compiles cleanly on Linux and Windows without NASM/CMake/Perl
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("TLS versions: {e}")))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("TLS config: {e}")))?;
    Ok(Arc::new(config))
}

// --- HTTP server ---

#[derive(Clone)]
pub struct ServerOptions {
    pub data: PathBuf,
    pub host: String,
    pub port: u16,
    pub tls: Option<Arc<rustls::ServerConfig>>,
    pub auth_fail_delay: Duration,
    pub quiet: bool,
    pub max_connections: usize,
}

impl ServerOptions {
    pub fn new(data: PathBuf) -> Self {
        Self {
            data,
            host: "127.0.0.1".into(),
            port: 8740,
            tls: None,
            auth_fail_delay: Duration::from_secs(1),
            quiet: false,
            max_connections: DEFAULT_MAX_CONNECTIONS,
        }
    }
}

struct ServerState {
    data: PathBuf,
    tls: Option<Arc<rustls::ServerConfig>>,
    auth_fail_delay: Duration,
    quiet: bool,
    max_connections: usize,
    active_connections: AtomicUsize,
    stop: AtomicBool,
}

struct ConnPermit {
    state: Arc<ServerState>,
}

impl ConnPermit {
    fn try_acquire(state: &Arc<ServerState>) -> Option<Self> {
        let max = state.max_connections.max(1);
        let mut cur = state.active_connections.load(Ordering::Acquire);
        loop {
            if cur >= max {
                return None;
            }
            match state.active_connections.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(Self {
                        state: Arc::clone(state),
                    })
                }
                Err(actual) => cur = actual,
            }
        }
    }
}

impl Drop for ConnPermit {
    fn drop(&mut self) {
        self.state.active_connections.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Running sync server bound to a local socket; drops and stops cleanly when `shutdown()` or `Drop` runs.
pub struct ServerHandle {
    addr: SocketAddr,
    scheme: &'static str,
    state: Arc<ServerState>,
    join: Option<thread::JoinHandle<()>>,
}

impl ServerHandle {
    pub fn start(opts: ServerOptions) -> io::Result<Self> {
        let listener = TcpListener::bind((opts.host.as_str(), opts.port))?;
        let addr = listener.local_addr()?;
        let scheme = if opts.tls.is_some() { "https" } else { "http" };
        let state = Arc::new(ServerState {
            data: opts.data,
            tls: opts.tls,
            auth_fail_delay: opts.auth_fail_delay,
            quiet: opts.quiet,
            max_connections: opts.max_connections.max(1),
            active_connections: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
        });
        let accept_state = Arc::clone(&state);
        let join = thread::spawn(move || accept_loop(listener, accept_state));
        Ok(Self {
            addr,
            scheme,
            state,
            join: Some(join),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn url(&self) -> String {
        format!("{}://{}", self.scheme, self.addr)
    }

    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        let wake_addr = if self.addr.ip().is_unspecified() {
            match self.addr {
                SocketAddr::V4(v4) => SocketAddr::from(([127, 0, 0, 1], v4.port())),
                SocketAddr::V6(v6) => SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], v6.port())),
            }
        } else {
            self.addr
        };
        let _ = TcpStream::connect_timeout(&wake_addr, Duration::from_millis(200));
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Runs the server in the foreground until stopped (used by the `serve` CLI command).
pub fn serve_blocking(opts: ServerOptions) -> io::Result<()> {
    let listener = TcpListener::bind((opts.host.as_str(), opts.port))?;
    let addr = listener.local_addr()?;
    let scheme = if opts.tls.is_some() { "https" } else { "http" };
    println!(
        "sebtype-sync on {scheme}://{}:{}, data in {}",
        opts.host,
        addr.port(),
        opts.data.display()
    );
    let _ = io::stdout().flush();
    let state = Arc::new(ServerState {
        data: opts.data,
        tls: opts.tls,
        auth_fail_delay: opts.auth_fail_delay,
        quiet: opts.quiet,
        max_connections: opts.max_connections.max(1),
        active_connections: AtomicUsize::new(0),
        stop: AtomicBool::new(false),
    });
    accept_loop(listener, state);
    Ok(())
}

fn accept_loop(listener: TcpListener, state: Arc<ServerState>) {
    for incoming in listener.incoming() {
        if state.stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(mut stream) = incoming else {
            continue;
        };
        let Some(permit) = ConnPermit::try_acquire(&state) else {
            if state.tls.is_none() {
                let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                let _ = write_reply(
                    &mut stream,
                    503,
                    b"server busy\n",
                    "text/plain; charset=utf-8",
                    true,
                );
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
            continue;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
        if thread::Builder::new()
            .spawn(move || {
                let _permit = permit;
                handle_tcp_connection(stream, &_permit.state);
            })
            .is_err()
            && !state.quiet
        {
            eprintln!("sebtype-sync: failed to spawn worker thread");
        }
    }
}

fn handle_tcp_connection(stream: TcpStream, state: &ServerState) {
    if let Some(tls_config) = &state.tls {
        let Ok(conn) = rustls::ServerConnection::new(Arc::clone(tls_config)) else {
            return;
        };
        let mut tls_stream = rustls::StreamOwned::new(conn, stream);
        let _ = serve_http_stream(&mut tls_stream, state);
        let _ = tls_stream.sock.shutdown(std::net::Shutdown::Write);
    } else {
        let mut plain = stream;
        let _ = serve_http_stream(&mut plain, state);
        let _ = plain.shutdown(std::net::Shutdown::Write);
    }
}

#[derive(Serialize)]
struct FileEntry {
    device: String,
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Serialize)]
struct FilesResponse {
    files: Vec<FileEntry>,
}

fn read_line_limited<R: BufRead>(
    reader: &mut R,
    out: &mut String,
    remaining: &mut usize,
) -> io::Result<usize> {
    out.clear();
    let mut bytes = Vec::new();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        let newline = buf.iter().position(|&b| b == b'\n');
        let take = newline.map_or(buf.len(), |p| p + 1);
        if take > *remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request headers too large",
            ));
        }
        bytes.extend_from_slice(&buf[..take]);
        reader.consume(take);
        *remaining -= take;
        if newline.is_some() {
            break;
        }
    }
    let len = bytes.len();
    *out = String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 HTTP header"))?;
    Ok(len)
}

fn reason_phrase(code: u16) -> &'static str {
    match code {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn write_reply<W: Write>(
    writer: &mut W,
    code: u16,
    body: &[u8],
    content_type: &str,
    close: bool,
) -> io::Result<()> {
    write!(
        writer,
        "HTTP/1.1 {code} {}\r\nServer: sebtype-sync\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n",
        reason_phrase(code),
        body.len()
    )?;
    if code == 401 {
        write!(
            writer,
            "WWW-Authenticate: Basic realm=\"sebtype-sync\", charset=\"UTF-8\"\r\n"
        )?;
    }
    if close {
        write!(writer, "Connection: close\r\n")?;
    }
    write!(writer, "\r\n")?;
    if !body.is_empty() {
        writer.write_all(body)?;
    }
    writer.flush()
}

fn authenticate(auth_header: Option<&str>, data: &Path) -> Option<String> {
    let header = auth_header?;
    let b64 = header.strip_prefix("Basic ")?;
    let decoded = base64_decode(b64.trim())?;
    let text = String::from_utf8(decoded).ok()?;
    let (name, password) = text.split_once(':')?;
    let users = load_users(data).ok()?;
    let stored = users.get(name)?;
    check_password(password, stored).then(|| name.to_string())
}

fn parse_file_target(path: &str) -> Option<(&str, &str)> {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() == 5 && parts[0].is_empty() && parts[1] == "v1" && parts[2] == "files" {
        let (device, name) = (parts[3], parts[4]);
        if is_valid_name(device) && is_synced_file(name) {
            return Some((device, name));
        }
    }
    None
}

fn sanitize_log_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            for esc in c.escape_debug() {
                out.push(esc);
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn log_request(state: &ServerState, method: &str, path: &str, code: u16) {
    if !state.quiet {
        eprintln!(
            "sebtype-sync: {} {} {code}",
            sanitize_log_field(method),
            sanitize_log_field(path)
        );
    }
}

fn serve_http_stream<S: Read + Write>(stream: &mut S, state: &ServerState) -> io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        let mut remaining = MAX_HEADER_BYTES;
        let n = match read_line_limited(&mut reader, &mut line, &mut remaining) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                return Ok(());
            }
            Err(_) => {
                let _ = write_reply(
                    reader.get_mut(),
                    400,
                    b"bad request\n",
                    "text/plain; charset=utf-8",
                    true,
                );
                return Ok(());
            }
        };
        if n == 0 {
            return Ok(());
        }
        let req_line = line.trim_end_matches(['\r', '\n']);
        let mut parts = req_line.split_whitespace();
        let (Some(method), Some(raw_target), Some(version), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            let _ = write_reply(
                reader.get_mut(),
                400,
                b"bad request\n",
                "text/plain; charset=utf-8",
                true,
            );
            return Ok(());
        };
        let method = method.to_string();
        let path = raw_target.split('?').next().unwrap_or("").to_string();
        let mut close = version == "HTTP/1.0";

        let mut authorization: Option<String> = None;
        let mut content_length: Option<String> = None;
        let mut has_content_length = false;
        let mut has_transfer_encoding = false;
        let mut expect_continue = false;
        let mut header_count = 0usize;

        loop {
            let n = read_line_limited(&mut reader, &mut line, &mut remaining)?;
            if n == 0 {
                return Ok(());
            }
            let hdr = line.trim_end_matches(['\r', '\n']);
            if hdr.is_empty() {
                break;
            }
            header_count += 1;
            if header_count > MAX_HEADERS {
                let _ = write_reply(
                    reader.get_mut(),
                    400,
                    b"too many headers\n",
                    "text/plain; charset=utf-8",
                    true,
                );
                return Ok(());
            }
            if let Some((name, value)) = hdr.split_once(':') {
                let name = name.trim();
                let value = value.trim();
                if name.eq_ignore_ascii_case("authorization") {
                    authorization = Some(value.to_string());
                } else if name.eq_ignore_ascii_case("content-length") {
                    if has_content_length {
                        let _ = write_reply(
                            reader.get_mut(),
                            400,
                            b"duplicate content-length\n",
                            "text/plain; charset=utf-8",
                            true,
                        );
                        return Ok(());
                    }
                    has_content_length = true;
                    content_length = Some(value.to_string());
                } else if name.eq_ignore_ascii_case("transfer-encoding") {
                    has_transfer_encoding = true;
                } else if name.eq_ignore_ascii_case("connection") {
                    if value
                        .split(',')
                        .any(|tok| tok.trim().eq_ignore_ascii_case("close"))
                    {
                        close = true;
                    }
                } else if name.eq_ignore_ascii_case("expect")
                    && value.eq_ignore_ascii_case("100-continue")
                {
                    expect_continue = true;
                }
            }
        }

        // Never reuse a connection after a body-less method that carried Content-Length or
        // Transfer-Encoding, preventing HTTP request smuggling into a subsequent pipelined parse.
        if method != "PUT" && (has_content_length || has_transfer_encoding) {
            close = true;
        }

        let Some(user) = authenticate(authorization.as_deref(), &state.data) else {
            if !state.auth_fail_delay.is_zero() {
                thread::sleep(state.auth_fail_delay);
            }
            // Close the connection so any unread request body cannot desynchronize the stream.
            close = true;
            log_request(state, &method, &path, 401);
            write_reply(
                reader.get_mut(),
                401,
                b"login needed\n",
                "text/plain; charset=utf-8",
                close,
            )?;
            return Ok(());
        };

        let files_root = state.data.join("files").join(&user);

        match method.as_str() {
            "GET" => {
                if path == "/v1/files" {
                    let mut files = Vec::new();
                    if let Ok(devs) = fs::read_dir(&files_root) {
                        let mut dev_names: Vec<String> = devs
                            .flatten()
                            .filter(|e| e.path().is_dir())
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .collect();
                        dev_names.sort();
                        for device in dev_names {
                            let dev_dir = files_root.join(&device);
                            if let Ok(entries) = fs::read_dir(&dev_dir) {
                                let mut file_names: Vec<String> = entries
                                    .flatten()
                                    .map(|e| e.file_name().to_string_lossy().into_owned())
                                    .collect();
                                file_names.sort();
                                for name in file_names {
                                    if !is_synced_file(&name) {
                                        continue;
                                    }
                                    let file_path = dev_dir.join(&name);
                                    if !file_path.is_file() {
                                        continue;
                                    }
                                    if let (Ok(meta), Ok(sha256)) =
                                        (fs::metadata(&file_path), sha256_file(&file_path))
                                    {
                                        files.push(FileEntry {
                                            device: device.clone(),
                                            name,
                                            size: meta.len(),
                                            sha256,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    let body = serde_json::to_vec(&FilesResponse { files })
                        .map_err(|e| io::Error::other(e.to_string()))?;
                    log_request(state, &method, &path, 200);
                    write_reply(reader.get_mut(), 200, &body, "application/json", close)?;
                } else if let Some((device, name)) = parse_file_target(&path) {
                    let file_path = files_root.join(device).join(name);
                    match fs::read(&file_path) {
                        Ok(bytes) => {
                            log_request(state, &method, &path, 200);
                            write_reply(
                                reader.get_mut(),
                                200,
                                &bytes,
                                "application/octet-stream",
                                close,
                            )?;
                        }
                        Err(_) => {
                            log_request(state, &method, &path, 404);
                            write_reply(
                                reader.get_mut(),
                                404,
                                b"not found\n",
                                "text/plain; charset=utf-8",
                                close,
                            )?;
                        }
                    }
                } else {
                    log_request(state, &method, &path, 404);
                    write_reply(
                        reader.get_mut(),
                        404,
                        b"not found\n",
                        "text/plain; charset=utf-8",
                        close,
                    )?;
                }
            }
            "PUT" => {
                let target: Option<(PathBuf, String, usize)> =
                    if let Some(crash_name) = path.strip_prefix("/v1/crashes/") {
                        if is_crash_name(crash_name) {
                            Some((
                                state.data.join("crashes").join(&user),
                                crash_name.to_string(),
                                MAX_CRASH,
                            ))
                        } else {
                            None
                        }
                    } else if let Some((device, name)) = parse_file_target(&path) {
                        Some((files_root.join(device), name.to_string(), MAX_FILE))
                    } else {
                        None
                    };

                let Some((folder, name, max_len)) = target else {
                    close = true;
                    log_request(state, &method, &path, 404);
                    write_reply(
                        reader.get_mut(),
                        404,
                        b"not found\n",
                        "text/plain; charset=utf-8",
                        close,
                    )?;
                    return Ok(());
                };

                let length = if has_transfer_encoding {
                    None
                } else {
                    content_length
                        .as_deref()
                        .and_then(|s| s.parse::<usize>().ok())
                };
                let Some(length) = length.filter(|&n| n <= max_len) else {
                    close = true;
                    log_request(state, &method, &path, 413);
                    write_reply(
                        reader.get_mut(),
                        413,
                        b"too large or no length\n",
                        "text/plain; charset=utf-8",
                        close,
                    )?;
                    return Ok(());
                };

                if expect_continue {
                    reader
                        .get_mut()
                        .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
                    reader.get_mut().flush()?;
                }

                let mut body = vec![0u8; length];
                if reader.read_exact(&mut body).is_err() {
                    return Ok(());
                }

                let dest = folder.join(&name);
                if write_atomic_private(&folder, ".upload-", &dest, &body).is_err() {
                    close = true;
                    log_request(state, &method, &path, 500);
                    write_reply(
                        reader.get_mut(),
                        500,
                        b"storage error\n",
                        "text/plain; charset=utf-8",
                        close,
                    )?;
                    return Ok(());
                }
                log_request(state, &method, &path, 204);
                write_reply(
                    reader.get_mut(),
                    204,
                    b"",
                    "text/plain; charset=utf-8",
                    close,
                )?;
            }
            "DELETE" => {
                if path != "/v1/files" {
                    log_request(state, &method, &path, 404);
                    write_reply(
                        reader.get_mut(),
                        404,
                        b"not found\n",
                        "text/plain; charset=utf-8",
                        close,
                    )?;
                } else {
                    match fs::remove_dir_all(&files_root) {
                        Ok(()) => {
                            log_request(state, &method, &path, 204);
                            write_reply(
                                reader.get_mut(),
                                204,
                                b"",
                                "text/plain; charset=utf-8",
                                close,
                            )?;
                        }
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {
                            log_request(state, &method, &path, 204);
                            write_reply(
                                reader.get_mut(),
                                204,
                                b"",
                                "text/plain; charset=utf-8",
                                close,
                            )?;
                        }
                        Err(_) => {
                            close = true;
                            log_request(state, &method, &path, 500);
                            write_reply(
                                reader.get_mut(),
                                500,
                                b"storage error\n",
                                "text/plain; charset=utf-8",
                                close,
                            )?;
                            return Ok(());
                        }
                    }
                }
            }
            _ => {
                log_request(state, &method, &path, 405);
                write_reply(
                    reader.get_mut(),
                    405,
                    b"method not allowed\n",
                    "text/plain; charset=utf-8",
                    close,
                )?;
            }
        }

        if close {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sebtype-sync-test-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn base64_encode(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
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

    fn raw_http(
        addr: SocketAddr,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        user: &str,
        password: &str,
    ) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).unwrap();
        let auth = base64_encode(format!("{user}:{password}").as_bytes());
        let payload = body.unwrap_or(b"");
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {auth}\r\nConnection: close\r\n"
        );
        if body.is_some() {
            req.push_str(&format!("Content-Length: {}\r\n", payload.len()));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        if !payload.is_empty() {
            // The server may reply early (e.g. 413) and close before reading an oversized body.
            let _ = stream.write_all(payload);
        }
        let _ = stream.flush();
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).unwrap();
        let sep = resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP response missing header separator");
        let head = String::from_utf8_lossy(&resp[..sep]);
        let status: u16 = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, resp[sep + 4..].to_vec())
    }

    fn start_test_server(data: &Path) -> ServerHandle {
        add_user(data, "alice", "made-up-pass").unwrap();
        let mut opts = ServerOptions::new(data.to_path_buf());
        opts.port = 0;
        opts.auth_fail_delay = Duration::ZERO;
        opts.quiet = true;
        ServerHandle::start(opts).unwrap()
    }

    #[test]
    fn password_is_stored_hashed_and_python_scrypt_compatible() {
        let data = temp_dir("hash");
        add_user(&data, "alice", "made-up-pass").unwrap();
        let stored = fs::read_to_string(data.join("users.json")).unwrap();
        assert!(!stored.contains("made-up-pass"));
        let users: BTreeMap<String, String> = serde_json::from_str(&stored).unwrap();
        let hash = &users["alice"];
        assert!(hash.starts_with("scrypt$16384$8$1$"));
        assert!(check_password("made-up-pass", hash));
        assert!(!check_password("wrong-pass", hash));

        // Hardcoded reference digest generated independently by Python 3:
        // hashlib.scrypt(b"made-up-pass", salt=bytes.fromhex("00112233445566778899aabbccddeeff"),
        //                n=16384, r=8, p=1, dklen=32).hex()
        let python_vector =
            "scrypt$16384$8$1$00112233445566778899aabbccddeeff$602c2f09fc5480496b6dde2ef49a0b5a237fb16b0146fcbbd0c2f896ece2ea19";
        assert!(check_password("made-up-pass", python_vector));
        assert!(!check_password("wrong-pass", python_vector));
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn wrong_password_is_refused() {
        let data = temp_dir("auth");
        let server = start_test_server(&data);
        let (code, _) = raw_http(server.addr(), "GET", "/v1/files", None, "alice", "wrong");
        assert_eq!(code, 401);
        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn put_list_get_delete() {
        let data = temp_dir("crud");
        let server = start_test_server(&data);
        let addr = server.addr();

        let (code, _) = raw_http(addr, "DELETE", "/v1/files", None, "alice", "made-up-pass");
        assert_eq!(code, 204);

        for name in [
            "rime_ice.userdb.txt",
            "mozc_dictionary.txt",
            "userdictionary.json",
            "mozc_learned.txt",
        ] {
            let (code, _) = raw_http(
                addr,
                "PUT",
                &format!("/v1/files/dev-a/{name}"),
                Some(b"made up\n"),
                "alice",
                "made-up-pass",
            );
            assert_eq!(code, 204, "PUT {name}");
        }

        let (code, body) = raw_http(addr, "GET", "/v1/files", None, "alice", "made-up-pass");
        assert_eq!(code, 200);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let names: Vec<(&str, &str)> = json["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["device"].as_str().unwrap(), f["name"].as_str().unwrap()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("dev-a", "mozc_dictionary.txt"),
                ("dev-a", "mozc_learned.txt"),
                ("dev-a", "rime_ice.userdb.txt"),
                ("dev-a", "userdictionary.json"),
            ]
        );

        let (code, body) = raw_http(
            addr,
            "GET",
            "/v1/files/dev-a/rime_ice.userdb.txt",
            None,
            "alice",
            "made-up-pass",
        );
        assert_eq!(code, 200);
        assert_eq!(body, b"made up\n");

        let (code, _) = raw_http(addr, "DELETE", "/v1/files", None, "alice", "made-up-pass");
        assert_eq!(code, 204);

        let (code, body) = raw_http(addr, "GET", "/v1/files", None, "alice", "made-up-pass");
        assert_eq!(code, 200);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["files"].as_array().unwrap().len(), 0);

        let (code, _) = raw_http(
            addr,
            "GET",
            "/v1/files/dev-a/mozc_dictionary.txt",
            None,
            "alice",
            "made-up-pass",
        );
        assert_eq!(code, 404);

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn only_synced_files_inside_the_users_folder() {
        let data = temp_dir("paths");
        let server = start_test_server(&data);
        let addr = server.addr();

        for path in [
            "/v1/files/dev-a/custom_phrase.txt",
            "/v1/files/dev-a/x.mozc_dictionary.txt",
            "/v1/files/../alice/x.userdb.txt",
            "/v1/files/dev-a/..%2Fx.userdb.txt",
            "/v1/files/.hidden/x.userdb.txt",
        ] {
            let (code, _) = raw_http(addr, "PUT", path, Some(b"x"), "alice", "made-up-pass");
            assert_eq!(code, 404, "{path}");
        }

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn crash_reports_go_to_their_own_folder() {
        let data = temp_dir("crash");
        let server = start_test_server(&data);
        let addr = server.addr();

        let name = "crash-20261111-202304-0a1b2c.txt";
        let (code, _) = raw_http(
            addr,
            "PUT",
            &format!("/v1/crashes/{name}"),
            Some(b"made up trace\n"),
            "alice",
            "made-up-pass",
        );
        assert_eq!(code, 204);
        assert_eq!(
            fs::read(data.join("crashes/alice").join(name)).unwrap(),
            b"made up trace\n"
        );

        // Crash reports do not appear in /v1/files and survive DELETE /v1/files.
        let (_, body) = raw_http(addr, "GET", "/v1/files", None, "alice", "made-up-pass");
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["files"].as_array().unwrap().len(), 0);
        assert_eq!(
            raw_http(addr, "DELETE", "/v1/files", None, "alice", "made-up-pass").0,
            204
        );
        assert!(data.join("crashes/alice").join(name).is_file());

        for path in [
            "/v1/crashes/../x.txt".to_string(),
            "/v1/crashes/crash-1.txt".to_string(),
            format!("/v1/crashes/sub/{name}"),
            format!("/v1/crashes/{name}.userdb.txt"),
        ] {
            let (code, _) = raw_http(addr, "PUT", &path, Some(b"x"), "alice", "made-up-pass");
            assert_eq!(code, 404, "{path}");
        }

        let too_big = vec![b'x'; MAX_CRASH + 1];
        let (code, _) = raw_http(
            addr,
            "PUT",
            &format!("/v1/crashes/{name}"),
            Some(&too_big),
            "alice",
            "made-up-pass",
        );
        assert_eq!(code, 413);

        // del_user deletes both files and crash reports.
        del_user(&data, "alice").unwrap();
        assert!(!data.join("crashes/alice").exists());
        assert_eq!(
            raw_http(addr, "GET", "/v1/files", None, "alice", "made-up-pass").0,
            401
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn adduser_validates_name_and_password_length() {
        let data = temp_dir("validate");
        assert!(add_user(&data, ".bad", "12345678").is_err());
        assert!(add_user(&data, "alice", "short").is_err());
        assert!(add_user(&data, "alice", "12345678").is_ok());
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn tls_server_loads_cert_and_serves_https() {
        let data = temp_dir("tls");
        let cert = data.join("cert.pem");
        let key = data.join("key.pem");
        let ok = std::process::Command::new("openssl")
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
            let _ = fs::remove_dir_all(&data);
            return;
        }
        add_user(&data, "alice", "made-up-pass").unwrap();
        let tls = load_tls_config(&cert, &key).unwrap();
        let mut opts = ServerOptions::new(data.clone());
        opts.port = 0;
        opts.tls = Some(tls);
        opts.auth_fail_delay = Duration::ZERO;
        opts.quiet = true;
        let server = ServerHandle::start(opts).unwrap();
        let out = std::process::Command::new("curl")
            .args(["--limit-rate", "35M", "-sS", "--cacert"])
            .arg(&cert)
            .args(["-u", "alice:made-up-pass"])
            .arg(format!("{}/v1/files", server.url()))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "HTTPS request failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "{\"files\":[]}");
        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn get_with_content_length_closes_connection_against_smuggling() {
        let data = temp_dir("smuggle");
        let server = start_test_server(&data);
        let addr = server.addr();

        assert_eq!(
            raw_http(
                addr,
                "PUT",
                "/v1/files/dev-a/rime_ice.userdb.txt",
                Some(b"keep me\n"),
                "alice",
                "made-up-pass"
            )
            .0,
            204
        );

        let auth = base64_encode(b"alice:made-up-pass");
        let smuggled = format!(
            "DELETE /v1/files HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {auth}\r\nConnection: close\r\n\r\n"
        );
        let outer = format!(
            "GET /v1/files HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {auth}\r\nContent-Length: {}\r\n\r\n{smuggled}",
            smuggled.len()
        );
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.write_all(outer.as_bytes()).unwrap();
        stream.flush().unwrap();
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).unwrap();
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(resp_str.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(resp_str.contains("Connection: close\r\n"));
        // Only one response (no 204 from the smuggled DELETE) and the file still exists.
        assert_eq!(resp_str.matches("HTTP/1.1 ").count(), 1);
        assert_eq!(
            raw_http(
                addr,
                "GET",
                "/v1/files/dev-a/rime_ice.userdb.txt",
                None,
                "alice",
                "made-up-pass"
            ),
            (200, b"keep me\n".to_vec())
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn max_connections_returns_503_when_saturated() {
        let data = temp_dir("busy");
        add_user(&data, "alice", "made-up-pass").unwrap();
        let mut opts = ServerOptions::new(data.clone());
        opts.port = 0;
        opts.auth_fail_delay = Duration::ZERO;
        opts.quiet = true;
        opts.max_connections = 1;
        let server = ServerHandle::start(opts).unwrap();

        // Hold the sole worker slot open with an idle TCP connection.
        let held = TcpStream::connect(server.addr()).unwrap();
        // Wait briefly for accept_loop to acquire the slot for `held`.
        let mut got_503 = false;
        for _ in 0..20 {
            let (code, _) = raw_http(
                server.addr(),
                "GET",
                "/v1/files",
                None,
                "alice",
                "made-up-pass",
            );
            if code == 503 {
                got_503 = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(got_503, "expected 503 when max_connections=1 is saturated");
        drop(held);

        // Once the first connection closes, normal requests succeed again.
        let mut recovered = false;
        for _ in 0..20 {
            let (code, _) = raw_http(
                server.addr(),
                "GET",
                "/v1/files",
                None,
                "alice",
                "made-up-pass",
            );
            if code == 200 {
                recovered = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(recovered, "server did not recover after connection closed");

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn log_escaping_strips_control_characters() {
        assert_eq!(
            sanitize_log_field("/v1/files\r\nFAKE 200\x1b[31m"),
            r"/v1/files\r\nFAKE 200\u{1b}[31m"
        );
    }

    #[test]
    fn duplicate_content_length_is_rejected_with_400() {
        let data = temp_dir("dup-cl");
        let server = start_test_server(&data);
        let auth = base64_encode(b"alice:made-up-pass");
        let req = format!(
            "PUT /v1/files/dev-a/rime_ice.userdb.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {auth}\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab"
        );
        let mut stream = TcpStream::connect(server.addr()).unwrap();
        stream.write_all(req.as_bytes()).unwrap();
        stream.flush().unwrap();
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).unwrap();
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(
            resp_str.starts_with("HTTP/1.1 400 Bad Request\r\n"),
            "unexpected response: {resp_str:?}"
        );
        assert!(resp_str.contains("Connection: close\r\n"));
        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }
}
