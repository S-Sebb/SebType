//! Platform-agnostic Rust sync protocol client & 3-way conflict-free merge engine
//! (#12, #14, #272, #273, #409, #452, #870, #923).
//!
//! Speaks the `/v1/files` HTTP Basic-auth protocol wire-compatibly with Android and v0.3.x+ peers.
//! HTTP transport is abstracted behind [`HttpTransport`] so PC plugs in its OS-proxy-aware `curl`
//! adapter (`pc/configurator`) while Android plugs in its own transport without desktop subprocesses.

use crate::{mozc, proto, rime, sha256, sync::Check};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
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

// --- HTTP transport abstraction ---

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

impl std::error::Error for TransportError {}

/// Platform-provided HTTP transport for the SebType `/v1/files` sync protocol.
///
/// Implementations must:
/// - Authenticate requests with HTTP Basic auth (or equivalent) to the configured server URL.
/// - Follow zero redirects so credentials never leave the configured origin.
/// - Classify TLS certificate/handshake failures as [`TransportError::Tls`].
pub trait HttpTransport {
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<HttpResponse, TransportError>;

    /// Bounded HTTP request that stops reading and returns `Ok(None)` if the response body exceeds
    /// `max_bytes`. Default delegates to [`Self::request`] and checks the buffered length.
    fn request_bounded(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        max_bytes: u64,
    ) -> Result<Option<HttpResponse>, TransportError> {
        let resp = self.request(method, path, body)?;
        if resp.body.len() as u64 > max_bytes {
            Ok(None)
        } else {
            Ok(Some(resp))
        }
    }
}

// --- Sync protocol client ---

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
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

impl std::error::Error for ClientError {}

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

pub struct Client<T: HttpTransport> {
    transport: T,
}

impl<T: HttpTransport> Client<T> {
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

    pub fn request_bounded(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        max_bytes: u64,
    ) -> Result<Option<Vec<u8>>, ClientError> {
        let Some(resp) = self
            .transport
            .request_bounded(method, path, body, max_bytes)?
        else {
            return Ok(None);
        };
        match resp.status {
            200..=299 => Ok(Some(resp.body)),
            401 | 403 => Err(ClientError::Login),
            code => Err(ClientError::Http(code)),
        }
    }

    pub fn upload_crash_report(&self, name: &str, body: &[u8]) -> Result<(), ClientError> {
        self.request("PUT", &format!("/v1/crashes/{name}"), Some(body))?;
        Ok(())
    }
}

/// Checks the address and login with one `GET /v1/files` (no redirects) and classifies the result.
pub fn check<T: HttpTransport>(client: &Client<T>) -> Check {
    match client.files() {
        Ok(_) => Check::Connected,
        Err(ClientError::Login) => Check::LoginFailed,
        Err(ClientError::Tls(_)) => Check::Tls,
        Err(ClientError::Http(429 | 503) | ClientError::Network(_) | ClientError::Io(_)) => {
            Check::Unreachable
        }
        Err(ClientError::Http(_) | ClientError::NotSebType) => Check::NotSebType,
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
            .and_then(|s| s.strip_suffix('"'))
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    let existing = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let gone_refs: HashSet<(&str, &str)> =
        gone.iter().map(|(p, w)| (p.as_str(), w.as_str())).collect();
    let mut out = String::with_capacity(existing.len() + words.len() * 24 + MARKER.len() + 2);
    let mut after_marker = false;
    for line in existing.lines() {
        if !after_marker {
            out.push_str(line);
            out.push('\n');
            if line == MARKER {
                after_marker = true;
            }
            continue;
        }
        let mut parts = line.split('\t');
        let keep = match (parts.next(), parts.next()) {
            (Some(w), Some(p)) => !gone_refs.contains(&(p, w)),
            _ => true,
        };
        if keep {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !after_marker {
        out.push_str(MARKER);
        out.push('\n');
    }
    for (pinyin, word) in words {
        out.push_str(word);
        out.push('\t');
        out.push_str(pinyin);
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
            let Some(mozc_path) = mozc_db else {
                continue;
            };
            let mozc_dir = mozc_path.parent().unwrap_or_else(|| Path::new("."));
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
            if sha256::sha256_bytes(existing) == f.sha256 {
                continue;
            }
        }
        let body = client.request("GET", &format!("/v1/files/{}/{}", f.device, f.name), None)?;
        if f.name == LEARNED_FILE && body.len() as u64 > MAX_LEARNED {
            continue;
        }
        if f.name == MOZC_FILE {
            let Some(mozc_path) = mozc_db else {
                continue;
            };
            let own = sync_dir.join(device).join(MOZC_FILE);
            counts.mozc_words += mozc_take_in(mozc_path, &own, &body, old.as_deref(), None)?;
        } else if f.name == ZH_FILE {
            let Some(rime_path) = rime_dir else {
                continue;
            };
            counts.rime_words += rime_take_in(rime_path, &own_zh, &body, old.as_deref(), None)?;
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
        let sha = sha256::sha256_bytes(&body);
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

// --- Android sync helpers & coordinator (#12, #14, #272, #273, #409, #918, #923) ---

/// Union of [`own_learned`] IDs across multiple directories (e.g. `japanese/` and legacy `.mozc/`).
pub fn own_learned_all(dirs: &[&Path]) -> io::Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for dir in dirs {
        out.extend(own_learned(dir)?);
    }
    Ok(out)
}

/// Persists `id` in `<dir>/mozc_learned.own` if not already present.
pub fn keep_own_learned_id(dir: &Path, id: &str) -> io::Result<()> {
    let mut ids = own_learned(dir)?;
    if ids.insert(id.to_string()) {
        let mut text = String::new();
        for d in &ids {
            text.push_str(d);
            text.push('\n');
        }
        write_file_atomic(&dir.join(OWN_LEARNED), text.as_bytes())?;
    }
    Ok(())
}

/// Removes pre-#272 `zh_my_words.userdb.txt` copies from `sync_dir/*/` when `own_path` does not yet exist.
pub fn drop_old_chinese_copies(own_path: &Path, sync_dir: &Path) -> io::Result<()> {
    if own_path.is_file() {
        return Ok(());
    }
    match fs::read_dir(sync_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let _ = rime::remove_if_present(&entry.path().join(ZH_FILE));
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Updates `own_path` from `words`, persists it atomically, and returns the formatted bytes.
pub fn stamp_and_save_entries(
    own_path: &Path,
    words: Option<&[WordTuple]>,
    now: u64,
) -> io::Result<Vec<u8>> {
    let stamped = own_file(own_path, words, Some(now))?;
    Ok(format_entries(&stamped))
}

/// Stamps `own_path` with `have`, merges another device's `new` (against `old`), and returns
/// `(winning_changes, formatted_merged_own_bytes)`. Does NOT overwrite `own_path` with the merged
/// result yet so the caller can apply `winning_changes` to its local store first, then save
/// `formatted_merged_own_bytes` atomically.
pub fn merge_and_diff_entries(
    own_path: &Path,
    have: Option<&[WordTuple]>,
    new: &[u8],
    old: Option<&[u8]>,
    now: u64,
) -> io::Result<(Vec<Entry>, Vec<u8>)> {
    let mut own = own_file(own_path, have, Some(now))?;
    let changes = merge(&mut own, new, old);
    let formatted = format_entries(&own);
    Ok((changes, formatted))
}

pub const JA_LEARNED_REMOTE: &str = "ja_learned.userdb.txt";
pub const LEGACY_RIME_LEARNED: &str = "rime_ice.userdb.txt";

pub struct AndroidPullPaths<'a> {
    pub user_dir: &'a Path,
    pub ja_dir: &'a Path,
    pub legacy_mozc_dir: &'a Path,
    pub own_zh_sync_file: &'a Path,
    /// Pending-merge marker for Chinese Pinyin (`no_backup/sync/merge-needed`).
    /// Persisted right after each downloaded snapshot so an interrupted pull, later
    /// personal-dictionary error, or process kill never strands learned words on disk.
    pub zh_merge_marker: &'a Path,
    /// Pending-merge marker for Chinese Wubi 86 (`no_backup/sync/wb-merge-needed`).
    pub wb_merge_marker: &'a Path,
    /// Pending-replay marker for Japanese learned conversions (`no_backup/sync/mozc-restart`).
    pub ja_replay_marker: &'a Path,
}

fn touch_marker(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if !path.exists() {
        fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(path)?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingDictDownload {
    pub name: String,
    pub local_path: String,
    pub new_bytes: Vec<u8>,
    pub old_bytes: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AndroidPullOutcome {
    pub own_id: String,
    pub remote_files: Vec<RemoteFile>,
    pub pending_dicts: Vec<PendingDictDownload>,
    pub zh_changed: bool,
    pub wb_changed: bool,
    pub ja_changed: bool,
    pub has_own_remote: bool,
    pub has_own_wb_remote: bool,
}

/// Pull phase of Android sync over [`HttpTransport`]: lists remote files, ensures installation ID,
/// drops pre-#272 Chinese copies, filters superseded legacy snapshots, downloads changed files
/// (enforcing `MAX_LEARNED` on Japanese learned files), writes learned snapshots atomically, and
/// returns changed personal dictionary payloads for Kotlin to apply before committing their cache
/// copies.
pub fn android_pull<T: HttpTransport>(
    client: &Client<T>,
    paths: &AndroidPullPaths<'_>,
) -> Result<AndroidPullOutcome, ClientError> {
    let sync_dir = paths.user_dir.join("sync");
    let remote = client.files()?;
    let own = rime::ensure_installation_id_strict(paths.user_dir)?;
    drop_old_chinese_copies(paths.own_zh_sync_file, &sync_dir)?;
    let mine = own_learned_all(&[paths.ja_dir, paths.legacy_mozc_dir])?;

    let has_new_zh: HashSet<&str> = remote
        .iter()
        .filter(|f| f.name == rime::ZH_LEARNED_SYNC_FILE)
        .map(|f| f.device.as_str())
        .collect();
    let has_new_ja: HashSet<&str> = remote
        .iter()
        .filter(|f| f.name == JA_LEARNED_REMOTE)
        .map(|f| f.device.as_str())
        .collect();

    let mut pending_dicts = Vec::new();
    let (mut zh_changed, mut wb_changed, mut ja_changed) = (false, false, false);
    let has_own_remote = remote.iter().any(|f| f.device == own);
    let has_own_wb_remote = remote
        .iter()
        .any(|f| f.device == own && f.name == rime::WUBI_SYNC_FILE);

    for file in &remote {
        let is_dict = matches!(file.name.as_str(), MOZC_FILE | WORDS_FILE | ZH_FILE);
        let is_ja_learned = file.name == JA_LEARNED_REMOTE;
        let is_legacy_ja = file.name == LEARNED_FILE;
        let is_picks = is_ja_learned || is_legacy_ja;
        let is_zh_learned = file.name == rime::ZH_LEARNED_SYNC_FILE;
        let is_wb_learned = file.name == rime::WUBI_SYNC_FILE;

        if file.device == own
            || !is_valid_name(&file.device)
            || !(is_dict || is_picks || is_rime_file(&file.name))
        {
            continue;
        }
        if file.name == LEGACY_RIME_LEARNED && has_new_zh.contains(file.device.as_str()) {
            let _ = rime::remove_if_present(&sync_dir.join(&file.device).join(LEGACY_RIME_LEARNED));
            continue;
        }
        if is_legacy_ja && has_new_ja.contains(file.device.as_str()) {
            let _ = rime::remove_if_present(
                &paths
                    .ja_dir
                    .join(LEARNED_DIR)
                    .join(format!("{}.txt", file.device)),
            );
            continue;
        }
        if is_picks && (file.size > MAX_LEARNED || mine.contains(&file.device)) {
            continue;
        }

        let local = if is_ja_learned {
            paths
                .ja_dir
                .join(mozc::JA_LEARNED_DIR)
                .join(format!("{}.tsv", file.device))
        } else if is_legacy_ja {
            paths
                .ja_dir
                .join(LEARNED_DIR)
                .join(format!("{}.txt", file.device))
        } else if is_zh_learned {
            sync_dir
                .join(&file.device)
                .join(rime::ZH_LEARNED_LOCAL_SYNC)
        } else if is_wb_learned {
            sync_dir.join(&file.device).join(rime::WUBI_LOCAL_SYNC)
        } else {
            sync_dir.join(&file.device).join(&file.name)
        };

        let old = match fs::read(&local) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(ref prev) = old {
            if sha256::sha256_bytes(prev) == file.sha256 {
                continue;
            }
        }

        let path = format!("/v1/files/{}/{}", file.device, file.name);
        let bytes = if is_picks {
            match client.request_bounded("GET", &path, None, MAX_LEARNED)? {
                Some(b) => b,
                None => continue,
            }
        } else {
            client.request("GET", &path, None)?
        };

        if is_dict {
            pending_dicts.push(PendingDictDownload {
                name: file.name.clone(),
                local_path: local.to_string_lossy().into_owned(),
                new_bytes: bytes,
                old_bytes: old,
            });
            continue;
        }

        write_file_atomic(&local, &bytes)?;
        if is_ja_learned {
            let _ = rime::remove_if_present(
                &paths
                    .ja_dir
                    .join(LEARNED_DIR)
                    .join(format!("{}.txt", file.device)),
            );
        }
        // Persist the pending-merge/replay marker immediately after committing each snapshot so a
        // subsequent download failure, PersonalDictionarySync.takeIn error, or process kill never
        // strands downloaded learned words without scheduling a merge/replay.
        if is_picks {
            touch_marker(paths.ja_replay_marker)?;
            ja_changed = true;
        } else if is_wb_learned {
            touch_marker(paths.wb_merge_marker)?;
            wb_changed = true;
        } else {
            touch_marker(paths.zh_merge_marker)?;
            zh_changed = true;
        }
    }

    Ok(AndroidPullOutcome {
        own_id: own,
        remote_files: remote,
        pending_dicts,
        zh_changed,
        wb_changed,
        ja_changed,
        has_own_remote,
        has_own_wb_remote,
    })
}

/// Push phase of Android sync over [`HttpTransport`]: reads own learned stores (JA, ZH Pinyin,
/// ZH Wubi 86), formats native + legacy-compat snapshots, merges caller-supplied personal
/// dictionary snapshots, diffs SHA-256 against `remote_files`, and uploads only changed files
/// (tolerating HTTP 404 on legacy `mozc_learned.txt`).
pub fn android_push<T: HttpTransport>(
    client: &Client<T>,
    own_id: &str,
    remote_files: &[RemoteFile],
    user_dir: &Path,
    ja_dir: &Path,
    legacy_mozc_dir: &Path,
    dict_snapshots: &[(&str, &[u8])],
) -> Result<usize, ClientError> {
    let uploaded: HashMap<&str, &str> = remote_files
        .iter()
        .filter(|f| f.device == own_id)
        .map(|f| (f.name.as_str(), f.sha256.as_str()))
        .collect();

    let mut to_upload: Vec<(String, Vec<u8>)> = Vec::new();

    // 1. Chinese Pinyin learned (lossy UTF-8 decode so legacy/corrupt bytes never block sync)
    let zh_file = user_dir.join(rime::LEARNED_TSV);
    let zh_entries = if zh_file.is_file() {
        let raw = fs::read(&zh_file)?;
        rime::parse_learned_tsv_strict(&String::from_utf8_lossy(&raw))
    } else {
        Vec::new()
    };
    if !zh_entries.is_empty() || uploaded.contains_key(rime::ZH_LEARNED_SYNC_FILE) {
        to_upload.push((
            rime::ZH_LEARNED_SYNC_FILE.to_string(),
            rime::format_learned_tsv(&zh_entries).into_bytes(),
        ));
    }
    if !zh_entries.is_empty() || uploaded.contains_key(LEGACY_RIME_LEARNED) {
        to_upload.push((
            LEGACY_RIME_LEARNED.to_string(),
            rime::format_rime_userdb_snapshot_compat(&zh_entries).into_bytes(),
        ));
    }

    // 2. Chinese Wubi 86 learned
    let wb_file = user_dir.join(rime::WUBI_LEARNED_TSV);
    let wb_entries = if wb_file.is_file() {
        let raw = fs::read(&wb_file)?;
        rime::parse_wubi_learned_tsv_strict(&String::from_utf8_lossy(&raw))
    } else {
        Vec::new()
    };
    if !wb_entries.is_empty() || uploaded.contains_key(rime::WUBI_SYNC_FILE) {
        to_upload.push((
            rime::WUBI_SYNC_FILE.to_string(),
            rime::format_wubi_learned_tsv(&wb_entries).into_bytes(),
        ));
    }

    // 3. Japanese learned (native + legacy compat)
    let ja_entries = mozc::read_own_ja_learned_with_fallback(ja_dir, Some(legacy_mozc_dir))?;
    let mut has_ja_upload = false;
    if !ja_entries.is_empty() || uploaded.contains_key(JA_LEARNED_REMOTE) {
        to_upload.push((
            JA_LEARNED_REMOTE.to_string(),
            mozc::format_ja_learned_tsv_sorted(&ja_entries).into_bytes(),
        ));
        has_ja_upload = true;
    }
    if !ja_entries.is_empty() || uploaded.contains_key(LEARNED_FILE) {
        to_upload.push((
            LEARNED_FILE.to_string(),
            mozc::format_mozc_learned_txt_sorted(&ja_entries).into_bytes(),
        ));
        has_ja_upload = true;
    }
    if has_ja_upload {
        keep_own_learned_id(ja_dir, own_id)?;
    }

    // 4. Personal dictionary snapshots
    for &(name, bytes) in dict_snapshots {
        to_upload.push((name.to_string(), bytes.to_vec()));
    }

    let mut count = 0usize;
    for (name, bytes) in to_upload {
        let sha = sha256::sha256_bytes(&bytes);
        if uploaded.get(name.as_str()).copied() == Some(sha.as_str()) {
            continue;
        }
        match client.request("PUT", &format!("/v1/files/{own_id}/{name}"), Some(&bytes)) {
            Ok(_) => count += 1,
            Err(ClientError::Http(404)) if name == LEARNED_FILE => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(count)
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::sync::{Arc, Mutex};

    type MemoryFiles = BTreeMap<(String, String), Vec<u8>>;

    /// Pure-Rust in-memory `/v1/files` server implementing [`HttpTransport`] for unit tests.
    #[derive(Clone, Default)]
    pub(crate) struct MemoryTransport {
        files: Arc<Mutex<MemoryFiles>>,
    }

    impl MemoryTransport {
        pub(crate) fn new() -> Self {
            Self::default()
        }
    }

    impl HttpTransport for MemoryTransport {
        fn request(
            &self,
            method: &str,
            path: &str,
            body: Option<&[u8]>,
        ) -> Result<HttpResponse, TransportError> {
            let mut store = self.files.lock().unwrap();
            match (method, path) {
                ("GET", "/v1/files") => {
                    let entries: Vec<serde_json::Value> = store
                        .iter()
                        .map(|((device, name), bytes)| {
                            serde_json::json!({
                                "device": device,
                                "name": name,
                                "sha256": sha256::sha256_bytes(bytes),
                                "size": bytes.len() as u64,
                            })
                        })
                        .collect();
                    let raw = serde_json::to_vec(&serde_json::json!({ "files": entries })).unwrap();
                    Ok(HttpResponse {
                        status: 200,
                        body: raw,
                    })
                }
                ("DELETE", "/v1/files") => {
                    store.clear();
                    Ok(HttpResponse {
                        status: 204,
                        body: Vec::new(),
                    })
                }
                (m, p) if p.starts_with("/v1/files/") => {
                    let rest = &p["/v1/files/".len()..];
                    let Some((device, name)) = rest.split_once('/') else {
                        return Ok(HttpResponse {
                            status: 400,
                            body: Vec::new(),
                        });
                    };
                    let key = (device.to_string(), name.to_string());
                    match m {
                        "GET" => match store.get(&key) {
                            Some(bytes) => Ok(HttpResponse {
                                status: 200,
                                body: bytes.clone(),
                            }),
                            None => Ok(HttpResponse {
                                status: 404,
                                body: Vec::new(),
                            }),
                        },
                        "PUT" => {
                            store.insert(key, body.unwrap_or(&[]).to_vec());
                            Ok(HttpResponse {
                                status: 204,
                                body: Vec::new(),
                            })
                        }
                        _ => Ok(HttpResponse {
                            status: 405,
                            body: Vec::new(),
                        }),
                    }
                }
                _ => Ok(HttpResponse {
                    status: 404,
                    body: Vec::new(),
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::MemoryTransport;
    use super::*;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/client-sync-client-{name}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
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
    fn client_syncs_two_devices_over_transport() {
        let root = temp_dir("two-devices");
        let client = Client::with_transport(MemoryTransport::new());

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
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn check_classifies_http_statuses_and_transport_errors() {
        struct FixedTransport(Result<HttpResponse, fn() -> TransportError>);
        impl HttpTransport for FixedTransport {
            fn request(
                &self,
                _method: &str,
                _path: &str,
                _body: Option<&[u8]>,
            ) -> Result<HttpResponse, TransportError> {
                match &self.0 {
                    Ok(r) => Ok(r.clone()),
                    Err(f) => Err(f()),
                }
            }
        }

        assert_eq!(
            check(&Client::with_transport(FixedTransport(Ok(HttpResponse {
                status: 200,
                body: b"{\"files\":[]}".to_vec(),
            })))),
            Check::Connected
        );
        assert_eq!(
            check(&Client::with_transport(FixedTransport(Ok(HttpResponse {
                status: 401,
                body: Vec::new(),
            })))),
            Check::LoginFailed
        );
        assert_eq!(
            check(&Client::with_transport(FixedTransport(Ok(HttpResponse {
                status: 429,
                body: Vec::new(),
            })))),
            Check::Unreachable
        );
        assert_eq!(
            check(&Client::with_transport(FixedTransport(Ok(HttpResponse {
                status: 503,
                body: Vec::new(),
            })))),
            Check::Unreachable
        );
        assert_eq!(
            check(&Client::with_transport(FixedTransport(Ok(HttpResponse {
                status: 302,
                body: Vec::new(),
            })))),
            Check::NotSebType
        );
        assert_eq!(
            check(&Client::with_transport(FixedTransport(Ok(HttpResponse {
                status: 200,
                body: b"<html>not sebtype</html>".to_vec(),
            })))),
            Check::NotSebType
        );
        assert_eq!(
            check(&Client::with_transport(FixedTransport(Err(|| {
                TransportError::Tls("self-signed".into())
            })))),
            Check::Tls
        );
        assert_eq!(
            check(&Client::with_transport(FixedTransport(Err(|| {
                TransportError::Network("refused".into())
            })))),
            Check::Unreachable
        );
    }

    #[test]
    fn deletions_and_edits_sync_between_two_devices() {
        let root = temp_dir("two-pcs");
        let client = Client::with_transport(MemoryTransport::new());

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
    fn chinese_my_words_sync_and_pre_272_migration() {
        let root = temp_dir("zh-sync");
        let transport = MemoryTransport::new();
        let client = Client::with_transport(transport.clone());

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
        struct CutOffTransport(MemoryTransport);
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
        let cut_off = Client::with_transport(CutOffTransport(transport));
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
    fn push_propagates_non_not_found_local_io_errors() {
        let root = temp_dir("push-io-err");
        let client = Client::with_transport(MemoryTransport::new());

        let sync_bad = root.join("sync-bad");
        fs::create_dir_all(&sync_bad).unwrap();
        fs::write(sync_bad.join("pc-err"), b"not a directory").unwrap();
        assert!(matches!(
            push(&client, "pc-err", &sync_bad, None, None),
            Err(ClientError::Io(_))
        ));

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
    fn android_pull_and_push_round_trip_over_transport() {
        let root = temp_dir("android-sync-rt");
        let client = Client::with_transport(MemoryTransport::new());

        let phone_a = root.join("phone-a");
        let a_user = phone_a.join("user");
        let a_ja = phone_a.join("ja");
        let a_mozc = phone_a.join("mozc");
        fs::create_dir_all(&a_user).unwrap();
        fs::create_dir_all(&a_ja).unwrap();
        fs::create_dir_all(&a_mozc).unwrap();
        fs::write(
            a_user.join("installation.yaml"),
            "installation_id: \"phone-a\"\n",
        )
        .unwrap();
        fs::write(
            a_user.join(rime::LEARNED_TSV),
            "# SebType zh_learned 1\nni hao\t你好\t3\t1750000010\t0\n",
        )
        .unwrap();
        fs::write(
            a_user.join(rime::WUBI_LEARNED_TSV),
            "# SebType wb86_learned 1\nwqiy\t你\t2\t1750000020\t0\n",
        )
        .unwrap();
        fs::write(
            a_ja.join(mozc::JA_LEARNED_TSV),
            "# SebType ja_learned 1\nかんじ\t漢字\t2\t1750000030\t0\n",
        )
        .unwrap();

        let dict_snaps = [
            (MOZC_FILE, "せぶ\tSebType\t名詞\t\t1000\n".as_bytes()),
            (WORDS_FILE, "[]".as_bytes()),
            (ZH_FILE, "xiaoming\t小明\t名詞\t\t1000\n".as_bytes()),
        ];
        let pushed = android_push(
            &client,
            "phone-a",
            &[],
            &a_user,
            &a_ja,
            &a_mozc,
            &dict_snaps,
        )
        .unwrap();
        assert_eq!(pushed, 8);

        let phone_b = root.join("phone-b");
        let b_user = phone_b.join("user");
        let b_ja = phone_b.join("ja");
        let b_mozc = phone_b.join("mozc");
        let b_own_zh = phone_b.join("no_backup/zh_my_words.userdb.txt");
        let b_zh_marker = phone_b.join("no_backup/sync/merge-needed");
        let b_wb_marker = phone_b.join("no_backup/sync/wb-merge-needed");
        let b_ja_marker = phone_b.join("no_backup/sync/mozc-restart");
        fs::create_dir_all(&b_user).unwrap();
        fs::create_dir_all(&b_ja).unwrap();
        fs::create_dir_all(&b_mozc).unwrap();
        let pull = android_pull(
            &client,
            &AndroidPullPaths {
                user_dir: &b_user,
                ja_dir: &b_ja,
                legacy_mozc_dir: &b_mozc,
                own_zh_sync_file: &b_own_zh,
                zh_merge_marker: &b_zh_marker,
                wb_merge_marker: &b_wb_marker,
                ja_replay_marker: &b_ja_marker,
            },
        )
        .unwrap();
        assert!(pull.zh_changed);
        assert!(pull.wb_changed);
        assert!(pull.ja_changed);
        assert!(b_zh_marker.is_file());
        assert!(b_wb_marker.is_file());
        assert!(b_ja_marker.is_file());
        assert!(!pull.has_own_remote);
        assert_eq!(pull.pending_dicts.len(), 3);
        assert!(b_user.join("sync/phone-a/zh_learned.txt").is_file());
        assert!(b_user.join("sync/phone-a/wb86_learned.txt").is_file());
        assert!(b_ja.join("ja_learned/phone-a.tsv").is_file());
        // Legacy rime_ice.userdb.txt & mozc_learned.txt were superseded by native files!
        assert!(!b_user.join("sync/phone-a/rime_ice.userdb.txt").exists());
        assert!(!b_ja.join("mozc_learned/phone-a.txt").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn android_pull_persists_merge_marker_before_later_download_failure() {
        struct FailSecondPeerTransport {
            inner: MemoryTransport,
            fail_path: String,
        }
        impl HttpTransport for FailSecondPeerTransport {
            fn request(
                &self,
                method: &str,
                path: &str,
                body: Option<&[u8]>,
            ) -> Result<HttpResponse, TransportError> {
                if method == "GET" && path == self.fail_path {
                    return Ok(HttpResponse {
                        status: 500,
                        body: Vec::new(),
                    });
                }
                self.inner.request(method, path, body)
            }
        }

        let root = temp_dir("android-pull-partial");
        let mem = MemoryTransport::new();
        let seed = Client::with_transport(mem.clone());
        seed.request(
            "PUT",
            &format!("/v1/files/peer-1/{}", rime::ZH_LEARNED_SYNC_FILE),
            Some("# SebType zh_learned 1\nni hao\t你好\t1\t1750000010\t0\n".as_bytes()),
        )
        .unwrap();
        seed.request(
            "PUT",
            &format!("/v1/files/peer-2/{}", rime::ZH_LEARNED_SYNC_FILE),
            Some("# SebType zh_learned 1\nxie xie\t谢谢\t1\t1750000020\t0\n".as_bytes()),
        )
        .unwrap();

        let client = Client::with_transport(FailSecondPeerTransport {
            inner: mem,
            fail_path: format!("/v1/files/peer-2/{}", rime::ZH_LEARNED_SYNC_FILE),
        });
        let user_dir = root.join("user");
        let ja_dir = root.join("ja");
        let mozc_dir = root.join("mozc");
        let own_zh = root.join("no_backup/zh_my_words.userdb.txt");
        let zh_marker = root.join("no_backup/sync/merge-needed");
        let wb_marker = root.join("no_backup/sync/wb-merge-needed");
        let ja_marker = root.join("no_backup/sync/mozc-restart");
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(&ja_dir).unwrap();
        fs::create_dir_all(&mozc_dir).unwrap();

        let err = android_pull(
            &client,
            &AndroidPullPaths {
                user_dir: &user_dir,
                ja_dir: &ja_dir,
                legacy_mozc_dir: &mozc_dir,
                own_zh_sync_file: &own_zh,
                zh_merge_marker: &zh_marker,
                wb_merge_marker: &wb_marker,
                ja_replay_marker: &ja_marker,
            },
        )
        .unwrap_err();
        assert!(matches!(err, ClientError::Http(500)));
        // Peer 1's snapshot and its pending-merge marker must already be persisted on disk.
        assert!(user_dir.join("sync/peer-1/zh_learned.txt").is_file());
        assert!(zh_marker.is_file());
        assert!(!wb_marker.exists());
        assert!(!ja_marker.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn android_push_ignores_404_only_for_legacy_mozc_learned() {
        struct RejectPath404 {
            inner: MemoryTransport,
            reject_suffix: String,
        }
        impl HttpTransport for RejectPath404 {
            fn request(
                &self,
                method: &str,
                path: &str,
                body: Option<&[u8]>,
            ) -> Result<HttpResponse, TransportError> {
                if method == "PUT" && path.ends_with(&self.reject_suffix) {
                    return Ok(HttpResponse {
                        status: 404,
                        body: Vec::new(),
                    });
                }
                self.inner.request(method, path, body)
            }
        }

        let root = temp_dir("android-push-404");
        let user_dir = root.join("user");
        let ja_dir = root.join("ja");
        let mozc_dir = root.join("mozc");
        fs::create_dir_all(&user_dir).unwrap();
        fs::create_dir_all(&ja_dir).unwrap();
        fs::create_dir_all(&mozc_dir).unwrap();
        fs::write(
            ja_dir.join(mozc::JA_LEARNED_TSV),
            "# SebType ja_learned 1\nかんじ\t漢字\t2\t1750000030\t0\n",
        )
        .unwrap();

        // 404 on legacy mozc_learned.txt is ignored; ja_learned.userdb.txt still uploads.
        let mem = MemoryTransport::new();
        let c1 = Client::with_transport(RejectPath404 {
            inner: mem.clone(),
            reject_suffix: format!("/{LEARNED_FILE}"),
        });
        let pushed = android_push(&c1, "phone-a", &[], &user_dir, &ja_dir, &mozc_dir, &[]).unwrap();
        assert_eq!(pushed, 1);
        let listed = Client::with_transport(mem).files().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, JA_LEARNED_REMOTE);

        // 404 on any other file (e.g. ja_learned.userdb.txt) still fails the push.
        let c2 = Client::with_transport(RejectPath404 {
            inner: MemoryTransport::new(),
            reject_suffix: format!("/{JA_LEARNED_REMOTE}"),
        });
        let err =
            android_push(&c2, "phone-a", &[], &user_dir, &ja_dir, &mozc_dir, &[]).unwrap_err();
        assert!(matches!(err, ClientError::Http(404)));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rime_installation_strips_only_matched_quotes() {
        let root = temp_dir("rime-install-quotes");
        let cases = [
            ("installation_id: \"pc-01\"\n", "pc-01"),
            ("installation_id: pc-02\n", "pc-02"),
            ("installation_id: \"pc-03\n", "\"pc-03"),
            ("installation_id: pc-04\"\n", "pc-04\""),
        ];
        for (idx, (yaml, expected_id)) in cases.iter().enumerate() {
            let dir = root.join(format!("case-{idx}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("installation.yaml"), yaml).unwrap();
            let (id, sync_dir) = rime_installation(&dir).unwrap();
            assert_eq!(id, *expected_id, "yaml={yaml:?}");
            assert_eq!(sync_dir, dir.join("sync"));
        }
        let _ = fs::remove_dir_all(&root);
    }
}
