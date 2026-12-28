//! SebType self-hosted sync server (#12, #14, #870): stores each user's per-device sync files
//! (`*.userdb.txt`, `mozc_dictionary.txt`, `userdictionary.json`, `mozc_learned.txt`) and crash
//! reports (`crashes/<user>/`) behind HTTP Basic authentication with scrypt-hashed passwords in
//! `users.json`.

use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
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
pub const DEFAULT_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const BODY_IO_TIMEOUT: Duration = Duration::from_secs(60);
const UPLOAD_BUF_SIZE: usize = 64 * 1024;
const MAX_AUTH_COOLDOWN_ENTRIES: usize = 4096;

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

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn create_private_temp(dir: &Path, prefix: &str) -> io::Result<(PathBuf, fs::File)> {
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
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create temporary file",
    ))
}

fn write_atomic_private(dir: &Path, prefix: &str, target: &Path, body: &[u8]) -> io::Result<()> {
    let (tmp, file) = create_private_temp(dir, prefix)?;
    let mut guard = TempFileGuard::new(tmp.clone());
    // Declare `file` after `guard` so on any early error `file` closes before `guard` unlinks
    // `tmp` (required on Windows, where open files cannot be deleted).
    let mut file = file;
    file.write_all(body)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, target)?;
    guard.disarm();
    Ok(())
}

enum StreamUploadError {
    ClientRead,
    Storage,
}

fn stream_atomic_private<R: Read>(
    dir: &Path,
    prefix: &str,
    target: &Path,
    reader: R,
    expected_len: u64,
) -> Result<(), StreamUploadError> {
    let (tmp, file) = create_private_temp(dir, prefix).map_err(|_| StreamUploadError::Storage)?;
    let mut guard = TempFileGuard::new(tmp.clone());
    let mut file = file;
    let mut limited = reader.take(expected_len);
    let mut buf = vec![0u8; UPLOAD_BUF_SIZE];
    let mut received: u64 = 0;
    loop {
        let n = match limited.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(StreamUploadError::ClientRead),
        };
        file.write_all(&buf[..n])
            .map_err(|_| StreamUploadError::Storage)?;
        received += n as u64;
    }
    if received != expected_len {
        return Err(StreamUploadError::ClientRead);
    }
    file.sync_all().map_err(|_| StreamUploadError::Storage)?;
    drop(file);
    fs::rename(&tmp, target).map_err(|_| StreamUploadError::Storage)?;
    guard.disarm();
    Ok(())
}

fn lock_users_file(data: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(data)?;
    let lock_path = data.join(".users.lock");
    let mut opts = fs::OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let file = opts.open(&lock_path)?;
    file.lock()?;
    Ok(file)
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
    let hash = hash_password(password).map_err(|e| e.to_string())?;
    let _lock = lock_users_file(data).map_err(|e| e.to_string())?;
    let mut users = load_users(data).map_err(|e| e.to_string())?;
    users.insert(name.to_string(), hash);
    save_users(data, &users).map_err(|e| e.to_string())
}

pub fn del_user(data: &Path, name: &str) -> Result<(), String> {
    if !is_valid_name(name) {
        return Err("a name is letters, digits, '.', '_' and '-', at most 64".into());
    }
    let _lock = lock_users_file(data).map_err(|e| e.to_string())?;
    let mut users = load_users(data).map_err(|e| e.to_string())?;
    users.remove(name);
    // Remove credentials before deleting user directories so new logins fail to authenticate
    // immediately and a partial directory-removal failure never leaves the account active.
    save_users(data, &users).map_err(|e| e.to_string())?;
    for kind in ["files", "crashes"] {
        let dir = data.join(kind).join(name);
        if let Err(e) = fs::remove_dir_all(&dir) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(e.to_string());
            }
        }
    }
    Ok(())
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
    pub header_read_timeout: Duration,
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
            header_read_timeout: DEFAULT_HEADER_READ_TIMEOUT,
            quiet: false,
            max_connections: DEFAULT_MAX_CONNECTIONS,
        }
    }
}

struct ConnTracker {
    total: usize,
    per_ip: HashMap<IpAddr, usize>,
}

type AuthBucketKey = (IpAddr, String);

struct AuthLimiter {
    cooldown_until: HashMap<AuthBucketKey, Instant>,
    active_sleeps: usize,
    active_verifications: usize,
}

struct ServerState {
    data: PathBuf,
    tls: Option<Arc<rustls::ServerConfig>>,
    auth_fail_delay: Duration,
    header_read_timeout: Duration,
    quiet: bool,
    max_connections: usize,
    connections: Mutex<ConnTracker>,
    auth_limiter: Mutex<AuthLimiter>,
    stop: AtomicBool,
}

impl ServerState {
    fn new(opts: ServerOptions) -> Arc<Self> {
        // Pre-initialize the dummy scrypt hash at startup so the first unknown username
        // does not pay 2x scrypt latency.
        let _ = dummy_password_hash();
        let header_read_timeout = if opts.header_read_timeout.is_zero() {
            DEFAULT_HEADER_READ_TIMEOUT
        } else {
            opts.header_read_timeout
        };
        Arc::new(Self {
            data: opts.data,
            tls: opts.tls,
            auth_fail_delay: opts.auth_fail_delay,
            header_read_timeout,
            quiet: opts.quiet,
            max_connections: opts.max_connections.max(1),
            connections: Mutex::new(ConnTracker {
                total: 0,
                per_ip: HashMap::new(),
            }),
            auth_limiter: Mutex::new(AuthLimiter {
                cooldown_until: HashMap::new(),
                active_sleeps: 0,
                active_verifications: 0,
            }),
            stop: AtomicBool::new(false),
        })
    }

    fn max_connections_per_ip(&self) -> usize {
        (self.max_connections / 2).max(1)
    }

    fn max_auth_sleeps(&self) -> usize {
        (self.max_connections / 4).max(1)
    }

    fn max_auth_verifications(&self) -> usize {
        (self.max_connections / 8).clamp(2, 8)
    }
}

struct ConnPermit {
    state: Arc<ServerState>,
    tracked_ip: Option<IpAddr>,
}

impl ConnPermit {
    fn try_acquire(state: &Arc<ServerState>, peer_ip: Option<IpAddr>) -> Option<Self> {
        let max_total = state.max_connections.max(1);
        let max_per_ip = state.max_connections_per_ip();
        // Exempt loopback peers (e.g. local Caddy/nginx reverse proxies) from the per-IP cap
        // so proxied deployments can still use all `max_connections`.
        let tracked_ip = peer_ip.filter(|ip| !ip.is_loopback());
        let mut tracker = state.connections.lock().unwrap_or_else(|e| e.into_inner());
        if tracker.total >= max_total {
            return None;
        }
        if let Some(ip) = tracked_ip {
            let count = tracker.per_ip.get(&ip).copied().unwrap_or(0);
            if count >= max_per_ip {
                return None;
            }
            tracker.per_ip.insert(ip, count + 1);
        }
        tracker.total += 1;
        Some(Self {
            state: Arc::clone(state),
            tracked_ip,
        })
    }
}

impl Drop for ConnPermit {
    fn drop(&mut self) {
        let mut tracker = self
            .state
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        tracker.total = tracker.total.saturating_sub(1);
        if let Some(ip) = self.tracked_ip {
            if let Some(count) = tracker.per_ip.get_mut(&ip) {
                if *count <= 1 {
                    tracker.per_ip.remove(&ip);
                } else {
                    *count -= 1;
                }
            }
        }
    }
}

enum AuthFailOutcome {
    Delay,
    Immediate401,
    RateLimited { retry_after_secs: u64 },
}

enum AuthPrecheck<'a> {
    Proceed(AuthVerifyGuard<'a>),
    RateLimited { retry_after_secs: u64 },
}

struct AuthVerifyGuard<'a> {
    state: &'a ServerState,
}

impl Drop for AuthVerifyGuard<'_> {
    fn drop(&mut self) {
        let mut limiter = self
            .state
            .auth_limiter
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        limiter.active_verifications = limiter.active_verifications.saturating_sub(1);
    }
}

struct AuthSleepGuard<'a> {
    state: &'a ServerState,
}

impl Drop for AuthSleepGuard<'_> {
    fn drop(&mut self) {
        let mut limiter = self
            .state
            .auth_limiter
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        limiter.active_sleeps = limiter.active_sleeps.saturating_sub(1);
    }
}

fn prune_cooldown_entries(cooldown_until: &mut HashMap<AuthBucketKey, Instant>, now: Instant) {
    if cooldown_until.len() < MAX_AUTH_COOLDOWN_ENTRIES {
        return;
    }
    cooldown_until.retain(|_, &mut until| until > now);
    if cooldown_until.len() >= MAX_AUTH_COOLDOWN_ENTRIES {
        let mut entries: Vec<(AuthBucketKey, Instant)> = cooldown_until
            .iter()
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        entries.sort_unstable_by_key(|(_, until)| *until);
        let evict_count = entries.len() / 2;
        for (key, _) in entries.into_iter().take(evict_count) {
            cooldown_until.remove(&key);
        }
    }
}

fn begin_auth_verification<'a>(
    state: &'a ServerState,
    peer_ip: Option<IpAddr>,
    bucket: &str,
) -> AuthPrecheck<'a> {
    let now = Instant::now();
    let delay = state.auth_fail_delay;
    let mut limiter = state.auth_limiter.lock().unwrap_or_else(|e| e.into_inner());
    if !delay.is_zero() {
        if let Some(ip) = peer_ip {
            let key = (ip, bucket.to_string());
            if let Some(&until) = limiter.cooldown_until.get(&key) {
                if until > now {
                    return AuthPrecheck::RateLimited {
                        retry_after_secs: delay.as_secs().max(1),
                    };
                }
            }
        }
    }
    if limiter.active_verifications >= state.max_auth_verifications() {
        return AuthPrecheck::RateLimited {
            retry_after_secs: 1,
        };
    }
    limiter.active_verifications += 1;
    AuthPrecheck::Proceed(AuthVerifyGuard { state })
}

fn record_auth_failure<'a>(
    state: &'a ServerState,
    peer_ip: Option<IpAddr>,
    bucket: &str,
) -> (AuthFailOutcome, Option<AuthSleepGuard<'a>>) {
    if state.auth_fail_delay.is_zero() {
        return (AuthFailOutcome::Immediate401, None);
    }
    let Some(ip) = peer_ip else {
        return (AuthFailOutcome::Immediate401, None);
    };
    let now = Instant::now();
    let delay = state.auth_fail_delay;
    let retry_after_secs = delay.as_secs().max(1);
    let key = (ip, bucket.to_string());
    let mut limiter = state.auth_limiter.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&until) = limiter.cooldown_until.get(&key) {
        if until > now {
            return (AuthFailOutcome::RateLimited { retry_after_secs }, None);
        }
    }
    prune_cooldown_entries(&mut limiter.cooldown_until, now);
    limiter.cooldown_until.insert(key, now + delay);
    if limiter.active_sleeps >= state.max_auth_sleeps() {
        return (AuthFailOutcome::RateLimited { retry_after_secs }, None);
    }
    limiter.active_sleeps += 1;
    (AuthFailOutcome::Delay, Some(AuthSleepGuard { state }))
}

fn clear_auth_failure(state: &ServerState, peer_ip: Option<IpAddr>, bucket: &str) {
    if state.auth_fail_delay.is_zero() {
        return;
    }
    if let Some(ip) = peer_ip {
        let now = Instant::now();
        let key = (ip, bucket.to_string());
        let mut limiter = state.auth_limiter.lock().unwrap_or_else(|e| e.into_inner());
        // Never erase an active cooldown recorded by a concurrent failed attempt; only drop
        // entries that have already expired.
        if limiter
            .cooldown_until
            .get(&key)
            .is_some_and(|&until| until <= now)
        {
            limiter.cooldown_until.remove(&key);
        }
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
        let state = ServerState::new(opts);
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
    let state = ServerState::new(opts);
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
        let peer_ip = stream.peer_addr().ok().map(|addr| addr.ip());
        let Some(permit) = ConnPermit::try_acquire(&state, peer_ip) else {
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
        let _ = stream.set_read_timeout(Some(state.header_read_timeout));
        let _ = stream.set_write_timeout(Some(BODY_IO_TIMEOUT));
        if thread::Builder::new()
            .spawn(move || {
                let _permit = permit;
                handle_tcp_connection(stream, peer_ip, &_permit.state);
            })
            .is_err()
            && !state.quiet
        {
            eprintln!("sebtype-sync: failed to spawn worker thread");
        }
    }
}

struct DeadlineTcpStream {
    inner: TcpStream,
    read_deadline: Option<Instant>,
}

impl DeadlineTcpStream {
    fn new(inner: TcpStream, read_deadline: Option<Instant>) -> Self {
        Self {
            inner,
            read_deadline,
        }
    }

    fn set_read_deadline(&mut self, deadline: Option<Instant>, fallback_timeout: Option<Duration>) {
        self.read_deadline = deadline;
        if let Some(dl) = deadline {
            if let Some(left) = dl.checked_duration_since(Instant::now()) {
                if !left.is_zero() {
                    let _ = self
                        .inner
                        .set_read_timeout(Some(left.max(Duration::from_millis(1))));
                }
            }
        } else {
            let _ = self.inner.set_read_timeout(fallback_timeout);
        }
    }
}

impl Read for DeadlineTcpStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(deadline) = self.read_deadline {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "read deadline exceeded",
                ));
            };
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "read deadline exceeded",
                ));
            }
            let _ = self
                .inner
                .set_read_timeout(Some(left.max(Duration::from_millis(1))));
        }
        self.inner.read(buf)
    }
}

impl Write for DeadlineTcpStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

trait HttpStream: Read + Write {
    fn set_read_deadline(&mut self, deadline: Option<Instant>, fallback_timeout: Option<Duration>);
}

impl HttpStream for DeadlineTcpStream {
    fn set_read_deadline(&mut self, deadline: Option<Instant>, fallback_timeout: Option<Duration>) {
        DeadlineTcpStream::set_read_deadline(self, deadline, fallback_timeout);
    }
}

impl HttpStream for rustls::StreamOwned<rustls::ServerConnection, DeadlineTcpStream> {
    fn set_read_deadline(&mut self, deadline: Option<Instant>, fallback_timeout: Option<Duration>) {
        self.sock.set_read_deadline(deadline, fallback_timeout);
    }
}

fn handle_tcp_connection(stream: TcpStream, peer_ip: Option<IpAddr>, state: &ServerState) {
    let initial_deadline = Some(Instant::now() + state.header_read_timeout);
    let deadline_stream = DeadlineTcpStream::new(stream, initial_deadline);
    if let Some(tls_config) = &state.tls {
        let Ok(conn) = rustls::ServerConnection::new(Arc::clone(tls_config)) else {
            return;
        };
        let mut tls_stream = rustls::StreamOwned::new(conn, deadline_stream);
        let _ = serve_http_stream(&mut tls_stream, peer_ip, state);
        let _ = tls_stream.sock.inner.shutdown(std::net::Shutdown::Write);
    } else {
        let mut plain = deadline_stream;
        let _ = serve_http_stream(&mut plain, peer_ip, state);
        let _ = plain.inner.shutdown(std::net::Shutdown::Write);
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
        429 => "Too Many Requests",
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
    write_reply_with_headers(writer, code, body, content_type, close, &[])
}

fn write_reply_with_headers<W: Write>(
    writer: &mut W,
    code: u16,
    body: &[u8],
    content_type: &str,
    close: bool,
    extra_headers: &[(&str, &str)],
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
    for (name, value) in extra_headers {
        write!(writer, "{name}: {value}\r\n")?;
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

fn dummy_password_hash() -> &'static str {
    static DUMMY_HASH: OnceLock<String> = OnceLock::new();
    DUMMY_HASH.get_or_init(|| {
        hash_password("sebtype-sync-dummy-password").unwrap_or_else(|_| {
            format!(
                "scrypt${SCRYPT_N}${SCRYPT_R}${SCRYPT_P}$00112233445566778899aabbccddeeff${}",
                "00".repeat(SCRYPT_DKLEN)
            )
        })
    })
}

fn parse_basic_auth(auth_header: Option<&str>) -> Option<(String, String)> {
    let header = auth_header?;
    let b64 = header.strip_prefix("Basic ")?;
    let decoded = base64_decode(b64.trim())?;
    let text = String::from_utf8(decoded).ok()?;
    let (name, password) = text.split_once(':')?;
    Some((name.to_string(), password.to_string()))
}

fn verify_credentials(name: &str, password: &str, data: &Path) -> Option<String> {
    let users = load_users(data).ok()?;
    match users.get(name) {
        Some(stored) => check_password(password, stored).then(|| name.to_string()),
        None => {
            let _ = check_password(password, dummy_password_hash());
            None
        }
    }
}

#[cfg(test)]
fn authenticate(auth_header: Option<&str>, data: &Path) -> Option<String> {
    let (name, password) = parse_basic_auth(auth_header)?;
    verify_credentials(&name, &password, data)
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

fn is_disconnect_or_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
    )
}

fn serve_http_stream<S: HttpStream>(
    stream: &mut S,
    peer_ip: Option<IpAddr>,
    state: &ServerState,
) -> io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut request_idx: usize = 0;
    loop {
        if request_idx > 0 {
            // Idle keep-alive: wait up to BODY_IO_TIMEOUT for the first byte of the next request,
            // then enforce header_read_timeout for the rest of the request line and headers.
            (*reader.get_mut()).set_read_deadline(None, Some(BODY_IO_TIMEOUT));
            match reader.fill_buf() {
                Ok([]) => return Ok(()),
                Ok(_) => {}
                Err(e) if is_disconnect_or_timeout(&e) => return Ok(()),
                Err(_) => return Ok(()),
            }
            (*reader.get_mut())
                .set_read_deadline(Some(Instant::now() + state.header_read_timeout), None);
        }
        request_idx = request_idx.saturating_add(1);

        let mut remaining = MAX_HEADER_BYTES;
        let n = match read_line_limited(&mut reader, &mut line, &mut remaining) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if is_disconnect_or_timeout(&e) => return Ok(()),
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
            let n = match read_line_limited(&mut reader, &mut line, &mut remaining) {
                Ok(0) => return Ok(()),
                Ok(n) => n,
                Err(e) if is_disconnect_or_timeout(&e) => return Ok(()),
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

        let parsed_auth = parse_basic_auth(authorization.as_deref());
        let auth_bucket = match &parsed_auth {
            Some((name, _)) if is_valid_name(name) => name.clone(),
            _ => String::new(),
        };

        let user = match parsed_auth {
            Some((name, password)) => match begin_auth_verification(state, peer_ip, &auth_bucket) {
                AuthPrecheck::RateLimited { retry_after_secs } => {
                    close = true;
                    let retry_after = retry_after_secs.to_string();
                    log_request(state, &method, &path, 429);
                    write_reply_with_headers(
                        reader.get_mut(),
                        429,
                        b"too many failed logins\n",
                        "text/plain; charset=utf-8",
                        close,
                        &[("Retry-After", &retry_after)],
                    )?;
                    return Ok(());
                }
                AuthPrecheck::Proceed(verify_guard) => {
                    let verified = verify_credentials(&name, &password, &state.data);
                    drop(verify_guard);
                    verified
                }
            },
            None => None,
        };

        let Some(user) = user else {
            // Close the connection so any unread request body cannot desynchronize the stream.
            close = true;
            let (outcome, sleep_guard) = record_auth_failure(state, peer_ip, &auth_bucket);
            match outcome {
                AuthFailOutcome::Delay => {
                    thread::sleep(state.auth_fail_delay);
                    drop(sleep_guard);
                    log_request(state, &method, &path, 401);
                    write_reply(
                        reader.get_mut(),
                        401,
                        b"login needed\n",
                        "text/plain; charset=utf-8",
                        close,
                    )?;
                }
                AuthFailOutcome::Immediate401 => {
                    log_request(state, &method, &path, 401);
                    write_reply(
                        reader.get_mut(),
                        401,
                        b"login needed\n",
                        "text/plain; charset=utf-8",
                        close,
                    )?;
                }
                AuthFailOutcome::RateLimited { retry_after_secs } => {
                    let retry_after = retry_after_secs.to_string();
                    log_request(state, &method, &path, 429);
                    write_reply_with_headers(
                        reader.get_mut(),
                        429,
                        b"too many failed logins\n",
                        "text/plain; charset=utf-8",
                        close,
                        &[("Retry-After", &retry_after)],
                    )?;
                }
            }
            return Ok(());
        };
        clear_auth_failure(state, peer_ip, &auth_bucket);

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

                (*reader.get_mut()).set_read_deadline(None, Some(BODY_IO_TIMEOUT));
                if expect_continue {
                    reader
                        .get_mut()
                        .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
                    reader.get_mut().flush()?;
                }

                let dest = folder.join(&name);
                match stream_atomic_private(&folder, ".upload-", &dest, &mut reader, length as u64)
                {
                    Ok(()) => {}
                    Err(StreamUploadError::ClientRead) => return Ok(()),
                    Err(StreamUploadError::Storage) => {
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

    #[test]
    fn unknown_user_rejected_with_dummy_scrypt_hash() {
        let data = temp_dir("unknown-user");
        add_user(&data, "alice", "made-up-pass").unwrap();
        assert!(dummy_password_hash().starts_with("scrypt$16384$8$1$"));

        for password in ["wrong-pass", "sebtype-sync-dummy-password"] {
            let auth = format!(
                "Basic {}",
                base64_encode(format!("nobody:{password}").as_bytes())
            );
            assert_eq!(authenticate(Some(&auth), &data), None);
        }
        let ok_auth = format!("Basic {}", base64_encode(b"alice:made-up-pass"));
        assert_eq!(
            authenticate(Some(&ok_auth), &data).as_deref(),
            Some("alice")
        );
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn connection_cap_exempts_loopback_and_caps_non_loopback_per_ip() {
        let data = temp_dir("per-ip-cap");
        add_user(&data, "alice", "made-up-pass").unwrap();
        let mut opts = ServerOptions::new(data.clone());
        opts.port = 0;
        opts.auth_fail_delay = Duration::ZERO;
        opts.quiet = true;
        // Global cap 4 -> non-loopback per-IP cap 2.
        opts.max_connections = 4;

        // Direct ConnPermit checks for loopback vs non-loopback peers.
        let state = ServerState::new(opts.clone());
        let loopback = Some(IpAddr::from([127, 0, 0, 1]));
        let remote_a = Some(IpAddr::from([198, 51, 100, 1]));
        let remote_b = Some(IpAddr::from([198, 51, 100, 2]));

        // Loopback is exempt from the per-IP cap and can use all 4 global slots.
        let lp1 = ConnPermit::try_acquire(&state, loopback).expect("loopback slot 1");
        let lp2 = ConnPermit::try_acquire(&state, loopback).expect("loopback slot 2");
        let lp3 = ConnPermit::try_acquire(&state, loopback).expect("loopback slot 3");
        let lp4 = ConnPermit::try_acquire(&state, loopback).expect("loopback slot 4");
        assert!(ConnPermit::try_acquire(&state, loopback).is_none());
        drop((lp1, lp2, lp3, lp4));

        // Non-loopback IP is capped at max_connections / 2 = 2 while another IP can still connect.
        let ra1 = ConnPermit::try_acquire(&state, remote_a).expect("remote_a slot 1");
        let ra2 = ConnPermit::try_acquire(&state, remote_a).expect("remote_a slot 2");
        assert!(
            ConnPermit::try_acquire(&state, remote_a).is_none(),
            "remote_a should hit per-IP cap (2)"
        );
        let rb1 = ConnPermit::try_acquire(&state, remote_b).expect("remote_b slot 1");
        let rb2 = ConnPermit::try_acquire(&state, remote_b).expect("remote_b slot 2");
        assert!(ConnPermit::try_acquire(&state, remote_b).is_none());
        drop(ra1);
        let ra3 = ConnPermit::try_acquire(&state, remote_a)
            .expect("remote_a recovers after releasing one slot");
        drop((ra2, ra3, rb1, rb2));

        // Live loopback server test: holding 2 idle connections still allows a 3rd request
        // (loopback is not halved to 2), while holding all 4 triggers 503.
        let server = ServerHandle::start(opts).unwrap();
        let held1 = TcpStream::connect(server.addr()).unwrap();
        let held2 = TcpStream::connect(server.addr()).unwrap();
        let (code, _) = raw_http(
            server.addr(),
            "GET",
            "/v1/files",
            None,
            "alice",
            "made-up-pass",
        );
        assert_eq!(code, 200, "loopback should not be capped at 2");

        let held3 = TcpStream::connect(server.addr()).unwrap();
        let held4 = TcpStream::connect(server.addr()).unwrap();
        let mut got_503 = false;
        for _ in 0..30 {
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
        assert!(got_503, "expected 503 once global cap (4) is saturated");

        drop((held1, held2, held3, held4));
        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn slow_header_connection_times_out_quickly() {
        let data = temp_dir("header-timeout");
        add_user(&data, "alice", "made-up-pass").unwrap();
        let mut opts = ServerOptions::new(data.clone());
        opts.port = 0;
        opts.auth_fail_delay = Duration::ZERO;
        opts.header_read_timeout = Duration::from_millis(120);
        opts.quiet = true;
        let server = ServerHandle::start(opts).unwrap();

        let mut stream = TcpStream::connect(server.addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let started = Instant::now();
        stream
            .write_all(b"GET /v1/files HTTP/1.1\r\nHost: 127.0.0.1\r\n")
            .unwrap();
        stream.flush().unwrap();
        let mut buf = Vec::new();
        let read_res = stream.read_to_end(&mut buf);
        let elapsed = started.elapsed();
        assert!(
            read_res.is_ok()
                || read_res.as_ref().is_err_and(|e| matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                )),
            "server did not close stalled header conn: {read_res:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "header timeout took too long: {elapsed:?}"
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn trickled_request_line_and_header_close_at_header_deadline() {
        let data = temp_dir("slowloris-trickle");
        add_user(&data, "alice", "made-up-pass").unwrap();
        let mut opts = ServerOptions::new(data.clone());
        opts.port = 0;
        opts.auth_fail_delay = Duration::ZERO;
        opts.header_read_timeout = Duration::from_millis(250);
        opts.quiet = true;
        let server = ServerHandle::start(opts).unwrap();

        // Send `prefix` up front, then trickle `trickle` 1 byte every ~45ms and assert the server
        // closes the connection near the 250ms deadline rather than letting the trickle finish.
        let run_trickle = |label: &str, prefix: &[u8], trickle: &[u8]| {
            let mut stream = TcpStream::connect(server.addr()).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(45)))
                .unwrap();
            let started = Instant::now();
            if !prefix.is_empty() {
                stream.write_all(prefix).unwrap();
                stream.flush().unwrap();
            }
            let mut sent = 0usize;
            let mut scratch = [0u8; 64];
            for &byte in trickle {
                if stream.write_all(&[byte]).is_err() {
                    break;
                }
                let _ = stream.flush();
                sent += 1;
                match stream.read(&mut scratch) {
                    Ok(0) => break,
                    Ok(_) => break,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
            let elapsed = started.elapsed();
            assert!(
                sent < trickle.len(),
                "{label}: server failed to cut off trickled bytes (sent {sent}/{})",
                trickle.len()
            );
            assert!(
                elapsed < Duration::from_millis(1500),
                "{label}: server took too long to close trickled connection: {elapsed:?}"
            );
        };

        // 1) Trickled request line (40 bytes * 45ms = 1.8s > 250ms deadline).
        run_trickle(
            "trickled request line",
            b"",
            b"GET /v1/files/dev-a/rime_ice.userdb.txt HTTP/1.1\r\n",
        );

        // 2) Complete request line followed by a trickled header line.
        run_trickle(
            "trickled header line",
            b"GET /v1/files HTTP/1.1\r\n",
            b"X-Slow-Header: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\r\n\r\n",
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn auth_failure_burst_rate_limits_without_blocking_workers() {
        let data = temp_dir("auth-burst");
        add_user(&data, "alice", "made-up-pass").unwrap();
        let mut opts = ServerOptions::new(data.clone());
        opts.port = 0;
        opts.auth_fail_delay = Duration::from_millis(500);
        opts.quiet = true;
        let server = ServerHandle::start(opts).unwrap();
        let addr = server.addr();

        let n = 6;
        let barrier = Arc::new(std::sync::Barrier::new(n));
        let started = Instant::now();
        let handles: Vec<_> = (0..n)
            .map(|_| {
                let b = Arc::clone(&barrier);
                thread::spawn(move || {
                    b.wait();
                    raw_http(addr, "GET", "/v1/files", None, "alice", "wrong-pass").0
                })
            })
            .collect();
        let codes: Vec<u16> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let elapsed = started.elapsed();

        let count_401 = codes.iter().filter(|&&c| c == 401).count();
        let count_429 = codes.iter().filter(|&&c| c == 429).count();
        assert_eq!(count_401, 1, "expected exactly one 401 sleeper: {codes:?}");
        assert_eq!(
            count_429,
            n - 1,
            "expected burst peers to return 429 promptly: {codes:?}"
        );
        assert!(
            elapsed >= Duration::from_millis(450),
            "single 401 should still honor auth_fail_delay: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(2000),
            "burst peers should not serialize auth_fail_delay sleeps: {elapsed:?}"
        );

        // After the 401 thread finishes its delay, valid credentials succeed again.
        let (ok_code, _) = raw_http(addr, "GET", "/v1/files", None, "alice", "made-up-pass");
        assert_eq!(ok_code, 200);

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn auth_cooldown_blocks_valid_login_per_user_and_bounds_scrypt() {
        let data = temp_dir("auth-cooldown");
        add_user(&data, "alice", "made-up-pass").unwrap();
        add_user(&data, "bob", "other-good-pass").unwrap();
        let mut opts = ServerOptions::new(data.clone());
        opts.port = 0;
        opts.auth_fail_delay = Duration::from_millis(500);
        opts.quiet = true;
        let server = ServerHandle::start(opts).unwrap();
        let addr = server.addr();

        // Trigger a failed login for alice in the background.
        let fail_handle =
            thread::spawn(move || raw_http(addr, "GET", "/v1/files", None, "alice", "wrong").0);

        // Wait deterministically until alice's cooldown is recorded in AuthLimiter.
        let alice_key = (IpAddr::from([127, 0, 0, 1]), "alice".to_string());
        let mut cooldown_until = None;
        for _ in 0..400 {
            let until = server
                .state
                .auth_limiter
                .lock()
                .unwrap()
                .cooldown_until
                .get(&alice_key)
                .copied();
            if until.is_some() {
                cooldown_until = until;
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let until = cooldown_until.expect("alice cooldown was not recorded");

        // (a) A valid login for alice sent during cooldown is rejected with 429 before scrypt.
        let (during_code, _) = raw_http(addr, "GET", "/v1/files", None, "alice", "made-up-pass");
        assert_eq!(
            during_code, 429,
            "valid login during cooldown must return 429"
        );

        // (b) A second user (bob) behind the same IP is not locked out by alice's failure.
        let (bob_code, _) = raw_http(addr, "GET", "/v1/files", None, "bob", "other-good-pass");
        assert_eq!(
            bob_code, 200,
            "bob behind 127.0.0.1 must not be blocked by alice's cooldown"
        );

        assert_eq!(fail_handle.join().unwrap(), 401);

        // Once auth_fail_delay elapses, alice's valid login succeeds with 200.
        if let Some(left) = until.checked_duration_since(Instant::now()) {
            thread::sleep(left + Duration::from_millis(20));
        }
        let (after_code, _) = raw_http(addr, "GET", "/v1/files", None, "alice", "made-up-pass");
        assert_eq!(after_code, 200, "alice login should succeed after cooldown");

        // (c) Concurrent scrypt verifications are strictly bounded by max_auth_verifications().
        let mut cap_opts = ServerOptions::new(data.clone());
        cap_opts.max_connections = 16; // max_auth_verifications = (16 / 8).clamp(2, 8) = 2
        let cap_state = ServerState::new(cap_opts);
        let ip = Some(IpAddr::from([198, 51, 100, 9]));
        let g1 = match begin_auth_verification(&cap_state, ip, "u1") {
            AuthPrecheck::Proceed(g) => g,
            AuthPrecheck::RateLimited { .. } => panic!("slot 1 should proceed"),
        };
        let g2 = match begin_auth_verification(&cap_state, ip, "u2") {
            AuthPrecheck::Proceed(g) => g,
            AuthPrecheck::RateLimited { .. } => panic!("slot 2 should proceed"),
        };
        assert!(matches!(
            begin_auth_verification(&cap_state, ip, "u3"),
            AuthPrecheck::RateLimited {
                retry_after_secs: 1
            }
        ));
        drop(g1);
        assert!(matches!(
            begin_auth_verification(&cap_state, ip, "u3"),
            AuthPrecheck::Proceed(_)
        ));
        drop(g2);

        // Cooldown map eviction removes the oldest half rather than clearing active cooldowns.
        let now = Instant::now();
        let mut map = HashMap::new();
        for i in 0..MAX_AUTH_COOLDOWN_ENTRIES {
            let key = (IpAddr::from([198, 51, 100, 1]), format!("u{i}"));
            map.insert(key, now + Duration::from_secs(10 + i as u64));
        }
        prune_cooldown_entries(&mut map, now);
        assert_eq!(map.len(), MAX_AUTH_COOLDOWN_ENTRIES / 2);
        assert!(
            !map.contains_key(&(IpAddr::from([198, 51, 100, 1]), "u0".to_string())),
            "oldest entry should be evicted"
        );
        assert!(
            map.contains_key(&(
                IpAddr::from([198, 51, 100, 1]),
                format!("u{}", MAX_AUTH_COOLDOWN_ENTRIES - 1)
            )),
            "newest entry should be retained"
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn clear_auth_failure_preserves_active_cooldown_and_removes_expired() {
        let data = temp_dir("clear-auth-race");
        let mut opts = ServerOptions::new(data.clone());
        opts.auth_fail_delay = Duration::from_secs(1);
        let state = ServerState::new(opts);
        let ip = IpAddr::from([198, 51, 100, 42]);
        let key = (ip, "alice".to_string());

        // Active cooldown recorded by a concurrent failure must survive clear_auth_failure.
        let active_until = Instant::now() + Duration::from_secs(5);
        state
            .auth_limiter
            .lock()
            .unwrap()
            .cooldown_until
            .insert(key.clone(), active_until);
        clear_auth_failure(&state, Some(ip), "alice");
        assert_eq!(
            state
                .auth_limiter
                .lock()
                .unwrap()
                .cooldown_until
                .get(&key)
                .copied(),
            Some(active_until)
        );
        assert!(matches!(
            begin_auth_verification(&state, Some(ip), "alice"),
            AuthPrecheck::RateLimited { .. }
        ));

        // Already-expired entry is cleaned up by clear_auth_failure.
        let expired_until = Instant::now();
        state
            .auth_limiter
            .lock()
            .unwrap()
            .cooldown_until
            .insert(key.clone(), expired_until);
        clear_auth_failure(&state, Some(ip), "alice");
        assert!(!state
            .auth_limiter
            .lock()
            .unwrap()
            .cooldown_until
            .contains_key(&key));

        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn put_streams_multi_chunk_body_and_cleans_up_on_short_read() {
        let data = temp_dir("stream-put");
        let server = start_test_server(&data);
        let addr = server.addr();

        // Multi-chunk body (> 3x 64 KiB upload buffer).
        let big: Vec<u8> = (0..(200 * 1024)).map(|i| (i % 251) as u8).collect();
        let (code, _) = raw_http(
            addr,
            "PUT",
            "/v1/files/dev-a/rime_ice.userdb.txt",
            Some(&big),
            "alice",
            "made-up-pass",
        );
        assert_eq!(code, 204);
        let dest = data.join("files/alice/dev-a/rime_ice.userdb.txt");
        assert_eq!(fs::read(&dest).unwrap(), big);

        // Truncated PUT must not overwrite dest or leak .upload-*.tmp files.
        let auth = base64_encode(b"alice:made-up-pass");
        let mut stream = TcpStream::connect(addr).unwrap();
        let req = format!(
            "PUT /v1/files/dev-a/rime_ice.userdb.txt HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Basic {auth}\r\nContent-Length: 100000\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).unwrap();
        stream.write_all(&[b'x'; 128]).unwrap();
        stream.flush().unwrap();
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut resp = Vec::new();
        let _ = stream.read_to_end(&mut resp);
        drop(stream);

        // Wait briefly for the worker to finish cleanup before checking the folder.
        let dev_dir = data.join("files/alice/dev-a");
        let mut entries = Vec::new();
        for _ in 0..20 {
            entries = fs::read_dir(&dev_dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            if entries.len() == 1 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(entries, vec!["rime_ice.userdb.txt"]);
        assert_eq!(fs::read(&dest).unwrap(), big);

        // 0-byte PUT succeeds cleanly.
        let (code, _) = raw_http(
            addr,
            "PUT",
            "/v1/files/dev-a/rime_ice.userdb.txt",
            Some(b""),
            "alice",
            "made-up-pass",
        );
        assert_eq!(code, 204);
        assert_eq!(fs::read(&dest).unwrap(), b"");

        server.shutdown();
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn concurrent_add_user_preserves_all_entries_and_del_user_cleans_up() {
        let data = temp_dir("users-lock");
        let n = 6;
        let barrier = Arc::new(std::sync::Barrier::new(n));
        let handles: Vec<_> = (0..n)
            .map(|i| {
                let d = data.clone();
                let b = Arc::clone(&barrier);
                thread::spawn(move || {
                    b.wait();
                    add_user(&d, &format!("user{i}"), "password123").unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert!(data.join(".users.lock").is_file());
        let users = load_users(&data).unwrap();
        assert_eq!(users.len(), n);
        for i in 0..n {
            assert!(users.contains_key(&format!("user{i}")));
        }

        fs::create_dir_all(data.join("files/user0/dev")).unwrap();
        fs::write(data.join("files/user0/dev/a.userdb.txt"), b"x").unwrap();
        fs::create_dir_all(data.join("crashes/user0")).unwrap();
        fs::write(
            data.join("crashes/user0/crash-20261111-202304-0a1b2c.txt"),
            b"y",
        )
        .unwrap();
        del_user(&data, "user0").unwrap();
        let users_after = load_users(&data).unwrap();
        assert!(!users_after.contains_key("user0"));
        assert_eq!(users_after.len(), n - 1);
        assert!(!data.join("files/user0").exists());
        assert!(!data.join("crashes/user0").exists());

        let _ = fs::remove_dir_all(&data);
    }
}
