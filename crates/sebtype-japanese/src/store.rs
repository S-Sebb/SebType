// SebType core: Japanese user learning store, My words, text dictionary importer, CRDT sync, and Mozc migration.
// Zero external dependencies. Apache-2.0, SebType.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::dict::{
    append_utf8, has_kana_text, hiragana_to_katakana, is_katakana_text, katakana_to_hiragana,
    JaDict,
};

pub const POS_NO_POS: u16 = 0;
pub const POS_NOUN: u16 = 1;
pub const POS_PROPER_NOUN: u16 = 4;
pub const POS_SUPPRESSION_WORD: u16 = 44;

pub type StoreClock = Arc<dyn Fn() -> i64 + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JaLearnedEntry {
    pub reading: String,
    pub surface: String,
    pub commits: i32,
    pub last_time: i64,
    pub deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JaUserWord {
    pub reading: String,
    pub surface: String,
    pub pos_type: u16,
    pub comment: String,
    /// True for `ja_my_words.tsv`, false for `ja_imported/*`.
    pub my_word: bool,
}

impl Default for JaUserWord {
    fn default() -> Self {
        Self {
            reading: String::new(),
            surface: String::new(),
            pos_type: POS_NOUN,
            comment: String::new(),
            my_word: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JaUserMatch {
    pub reading: String,
    pub surface: String,
    pub comment: String,
    pub pos_type: u16,
    pub commits: i32,
    pub last_time: i64,
    pub learned: bool,
    pub my_word: bool,
}

impl Default for JaUserMatch {
    fn default() -> Self {
        Self {
            reading: String::new(),
            surface: String::new(),
            comment: String::new(),
            pos_type: POS_NOUN,
            commits: 0,
            last_time: 0,
            learned: false,
            my_word: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JaNextMatch {
    pub surface: String,
    pub commits: i32,
    pub last_time: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JaForgottenState {
    pub here: i64,
    pub devices: BTreeMap<String, i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MozcProtoDict {
    pub name: String,
    pub entries: Vec<JaUserWord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LearnUndoRecord {
    pub reading: String,
    pub surface: String,
    pub had_prev: bool,
    pub prev_entry: JaLearnedEntry,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransitionUndoRecord {
    pub prev_surface: String,
    pub next_surface: String,
}

#[derive(Clone, Copy, Debug, Default)]
struct BigramVal {
    commits: i32,
    last_time: i64,
}

/// Per-profile advisory file lock serializing WAL appends, compaction, reload, and forget across processes/instances.
struct ProfileLock {
    file: Option<File>,
}

impl ProfileLock {
    fn acquire(user_dir: &str) -> std::io::Result<Self> {
        if user_dir.is_empty() {
            return Ok(Self { file: None });
        }
        let dir = Path::new(user_dir);
        if !dir.exists() {
            return Ok(Self { file: None });
        }
        if !dir.is_dir() {
            return Err(std::io::Error::other("user_dir is not a directory"));
        }
        let lock_path = dir.join("ja_learned.lock");
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(lock_path)?;
        file.lock()?;
        Ok(Self { file: Some(file) })
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        if let Some(ref f) = self.file {
            let _ = f.unlock();
        }
    }
}

fn read_file_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    if path.is_dir() {
        return Err(std::io::Error::other("path is a directory"));
    }
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn atomic_write_bytes(path: &Path, data: &[u8]) -> bool {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);
    let write_ok = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
        Ok(())
    })()
    .is_ok();
    if !write_ok {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    true
}

fn parse_i64_strict(s: &str) -> Option<i64> {
    if s.is_empty() || s.starts_with('+') {
        return None;
    }
    s.parse::<i64>().ok()
}

fn parse_i32_strict(s: &str) -> Option<i32> {
    if s.is_empty() || s.starts_with('+') {
        return None;
    }
    s.parse::<i32>().ok()
}

fn sanitize_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\t' | '\r' | '\n') {
            continue;
        }
        out.push(c);
    }
    out
}

fn trim_view(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r'))
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let mut fields = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let mut field = String::new();
        if bytes[i] == b'"' {
            i += 1;
            let mut start = i;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    field.push_str(&line[start..i]);
                    if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                        field.push('"');
                        i += 2;
                        start = i;
                    } else {
                        i += 1;
                        start = i;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if start < i && i <= bytes.len() {
                field.push_str(&line[start..i]);
            }
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b',' {
                i += 1;
            }
        } else if let Some(rel) = line[i..].find(',') {
            field.push_str(&line[i..i + rel]);
            i += rel + 1;
        } else {
            field.push_str(&line[i..]);
            i = bytes.len();
        }
        fields.push(field);
    }
    fields
}

// --- Encoding Detection & Decoding for External Japanese User Dictionaries ---

fn decode_utf16(raw: &[u8], big_endian: bool) -> String {
    let mut units = Vec::with_capacity(raw.len() / 2);
    let mut i = 0usize;
    while i + 1 < raw.len() {
        let u = if big_endian {
            u16::from_be_bytes([raw[i], raw[i + 1]])
        } else {
            u16::from_le_bytes([raw[i], raw[i + 1]])
        };
        units.push(u);
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

fn decode_shift_jis_fallback(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len() * 2);
    let mut i = 0usize;
    while i < raw.len() {
        let b1 = raw[i];
        if b1 < 0x80 {
            out.push(b1 as char);
            i += 1;
        } else if (0xA1..=0xDF).contains(&b1) {
            append_utf8(0xFF61u32 + (b1 - 0xA1) as u32, &mut out);
            i += 1;
        } else if i + 1 < raw.len() {
            let b2 = raw[i + 1];
            if b1 == 0x82 && (0x9F..=0xF1).contains(&b2) {
                append_utf8(0x3041u32 + (b2 - 0x9F) as u32, &mut out);
            } else if b1 == 0x83 && (0x40..=0x96).contains(&b2) && b2 != 0x7F {
                let idx = if b2 < 0x7F {
                    (b2 - 0x40) as u32
                } else {
                    (b2 - 0x41) as u32
                };
                append_utf8(0x30A1u32 + idx, &mut out);
            } else {
                out.push('\u{FFFD}');
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn decode_shift_jis_to_utf8(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    #[cfg(windows)]
    {
        extern "system" {
            fn MultiByteToWideChar(
                code_page: u32,
                dw_flags: u32,
                lp_multi_byte_str: *const u8,
                cb_multi_byte: i32,
                lp_wide_char_str: *mut u16,
                cch_wide_char: i32,
            ) -> i32;
        }
        if let Ok(len_i32) = i32::try_from(raw.len()) {
            let wlen = unsafe {
                MultiByteToWideChar(932, 0, raw.as_ptr(), len_i32, std::ptr::null_mut(), 0)
            };
            if wlen > 0 {
                let mut ws = vec![0u16; wlen as usize];
                let wrote = unsafe {
                    MultiByteToWideChar(932, 0, raw.as_ptr(), len_i32, ws.as_mut_ptr(), wlen)
                };
                if wrote > 0 {
                    ws.truncate(wrote as usize);
                    return String::from_utf16_lossy(&ws);
                }
            }
        }
    }
    #[cfg(all(unix, not(target_os = "android")))]
    {
        use std::ffi::{c_char, c_int, c_void, CStr};

        #[cfg_attr(target_os = "macos", link(name = "iconv"))]
        extern "C" {
            fn iconv_open(tocode: *const c_char, fromcode: *const c_char) -> *mut c_void;
            fn iconv(
                cd: *mut c_void,
                inbuf: *mut *mut c_char,
                inbytesleft: *mut usize,
                outbuf: *mut *mut c_char,
                outbytesleft: *mut usize,
            ) -> usize;
            fn iconv_close(cd: *mut c_void) -> c_int;
        }

        let invalid = usize::MAX as *mut c_void;
        let to_ignore = CStr::from_bytes_with_nul(b"UTF-8//IGNORE\0").unwrap();
        let to_plain = CStr::from_bytes_with_nul(b"UTF-8\0").unwrap();
        let from_cp932 = CStr::from_bytes_with_nul(b"CP932\0").unwrap();
        let from_sjis = CStr::from_bytes_with_nul(b"SHIFT_JIS\0").unwrap();

        let mut cd = unsafe { iconv_open(to_ignore.as_ptr(), from_cp932.as_ptr()) };
        if cd == invalid {
            cd = unsafe { iconv_open(to_plain.as_ptr(), from_sjis.as_ptr()) };
        }
        if cd != invalid {
            let mut out = vec![0u8; raw.len().saturating_mul(3).saturating_add(16)];
            let mut in_ptr = raw.as_ptr() as *mut c_char;
            let mut in_left = raw.len();
            let mut out_offset = 0usize;

            while in_left > 0 {
                let mut out_ptr = unsafe { out.as_mut_ptr().add(out_offset) as *mut c_char };
                let mut out_left = out.len() - out_offset;
                let r = unsafe {
                    iconv(cd, &mut in_ptr, &mut in_left, &mut out_ptr, &mut out_left)
                };
                out_offset = out.len() - out_left;
                if r == usize::MAX {
                    let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    // E2BIG is 7 on Linux/macOS/BSD
                    if err == 7 || out_left < 8 {
                        let new_len = out.len().saturating_mul(2).max(out_offset + 64);
                        out.resize(new_len, 0);
                        continue;
                    }
                    // Skip invalid byte and continue
                    in_ptr = unsafe { in_ptr.add(1) };
                    in_left -= 1;
                }
            }
            unsafe {
                iconv_close(cd);
            }
            out.truncate(out_offset);
            return String::from_utf8_lossy(&out).into_owned();
        }
    }
    decode_shift_jis_fallback(raw)
}

fn normalize_user_dict_encoding(raw: &[u8]) -> String {
    // 1. UTF-8 BOM
    if let Some(rest) = raw.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8_lossy(rest).into_owned();
    }
    // 2. UTF-16 LE BOM
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        return decode_utf16(&raw[2..], false);
    }
    // 3. UTF-16 BE BOM
    if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        return decode_utf16(&raw[2..], true);
    }
    // 4. BOM-less UTF-16 heuristic
    let probe = raw.len().min(256);
    let mut odd_nulls = 0usize;
    let mut even_nulls = 0usize;
    for (i, &b) in raw[..probe].iter().enumerate() {
        if b == 0 {
            if (i & 1) != 0 {
                odd_nulls += 1;
            } else {
                even_nulls += 1;
            }
        }
    }
    if odd_nulls >= 4 && even_nulls == 0 {
        return decode_utf16(raw, false);
    }
    if even_nulls >= 4 && odd_nulls == 0 {
        return decode_utf16(raw, true);
    }
    // 5. Valid UTF-8
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_owned();
    }
    // 6. Legacy Shift-JIS / CP932
    decode_shift_jis_to_utf8(raw)
}

// --- Zero-dependency Protobuf Wire Reader ---

struct ProtoField<'a> {
    number: u32,
    wire_type: u8,
    varint: u64,
    bytes: &'a [u8],
}

fn read_varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut n = 0u64;
    let mut shift = 0u32;
    while *i < b.len() {
        let c = b[*i];
        *i += 1;
        n |= ((c & 0x7F) as u64) << shift;
        if (c & 0x80) == 0 {
            return Some(n);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

fn parse_proto_fields(b: &[u8]) -> Option<Vec<ProtoField<'_>>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let key = read_varint(b, &mut i)?;
        let number = (key >> 3) as u32;
        let wire_type = (key & 7) as u8;
        let mut varint = 0u64;
        let mut bytes: &[u8] = &[];
        match wire_type {
            0 => {
                varint = read_varint(b, &mut i)?;
            }
            1 => {
                if i + 8 > b.len() {
                    return None;
                }
                i += 8;
            }
            2 => {
                let len = read_varint(b, &mut i)?;
                let len = usize::try_from(len).ok()?;
                if len > b.len() - i {
                    return None;
                }
                bytes = &b[i..i + len];
                i += len;
            }
            5 => {
                if i + 4 > b.len() {
                    return None;
                }
                i += 4;
            }
            _ => return None,
        }
        out.push(ProtoField {
            number,
            wire_type,
            varint,
            bytes,
        });
    }
    Some(out)
}

#[derive(Default)]
pub struct JaStore {
    user_dir: String,
    legacy_mozc_dir: String,
    clock: Option<StoreClock>,
    forget_error: String,
    migrated_half_width_space: Option<bool>,

    own: BTreeMap<(String, String), JaLearnedEntry>,
    own_dirty: bool,
    pending_rollback_keys: BTreeSet<(String, String)>,
    synced: BTreeMap<String, Vec<JaLearnedEntry>>,
    synced_by_reading: HashMap<String, Vec<(String, JaLearnedEntry)>>,
    user_words_by_reading: HashMap<String, Vec<JaUserWord>>,
    forgotten: JaForgottenState,
    wal_writes: i32,
    dir_created: bool,

    bigrams: BTreeMap<String, BTreeMap<String, BigramVal>>,
    bigrams_dirty: bool,

    user_words: Vec<JaUserWord>,

    by_reading: HashMap<String, Vec<JaUserMatch>>,
    ordered_by_reading: BTreeMap<String, Vec<JaUserMatch>>,
    suppressed: BTreeSet<(String, String)>,
}

impl JaStore {
    pub const HEADER: &'static str = "# SebType ja_learned 1\n";
    pub const MOZC_LEARNED_HEADER: &'static str = "# SebType mozc_learned 1\n";
    pub const MAX_LEARNED: usize = 20_000;
    pub const MAX_BIGRAMS: usize = 10_000;
    pub const EARLIEST_TIME: i64 = 1_577_836_800; // 2020-01-01
    pub const MAX_FUTURE_SKEW: i64 = 86_400; // +1 day
    pub const COMPACT_THRESHOLD: i32 = 64;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn init(
        &mut self,
        user_dir: impl Into<String>,
        legacy_mozc_dir: impl Into<String>,
        _dict: Option<&JaDict>,
        clock: Option<StoreClock>,
    ) {
        self.user_dir = user_dir.into();
        self.legacy_mozc_dir = legacy_mozc_dir.into();
        self.clock = clock;
        self.migrated_half_width_space = None;
        if !self.user_dir.is_empty() {
            if !self.legacy_mozc_dir.is_empty() {
                self.migrate_from_legacy_mozc();
            }
            self.load_migrated_prefs();
        }
        self.reload();
    }

    pub fn forget_error(&self) -> &str {
        &self.forget_error
    }

    pub fn migrated_half_width_space(&self) -> Option<bool> {
        self.migrated_half_width_space
    }

    fn now_sec(&self) -> i64 {
        if let Some(ref clk) = self.clock {
            return clk();
        }
        if let Ok(v) = std::env::var("SEBTYPE_FIXED_NOW") {
            if let Ok(t) = v.parse::<i64>() {
                if t >= 0 {
                    return t;
                }
            }
        }
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    // --- Static Parsers / Formatters ---

    pub fn parse_learned_tsv(content: &str) -> Vec<JaLearnedEntry> {
        Self::parse_learned_tsv_bytes(content.as_bytes(), false)
    }

    /// Parses raw TSV/WAL bytes line-by-line so invalid UTF-8 rows or (when `require_newline` is true)
    /// truncated trailing WAL lines are skipped without erasing valid learned words.
    pub fn parse_learned_tsv_bytes(mut content: &[u8], require_newline: bool) -> Vec<JaLearnedEntry> {
        let mut out = Vec::new();
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        if let Some(rest) = content.strip_prefix(Self::HEADER.as_bytes()) {
            content = rest;
        }
        let mut pos = 0usize;
        while pos < content.len() {
            let (mut raw_line, next_pos) = match content[pos..].iter().position(|&b| b == b'\n') {
                Some(rel) => (&content[pos..pos + rel], pos + rel + 1),
                None => {
                    if require_newline {
                        break;
                    }
                    (&content[pos..], content.len())
                }
            };
            pos = next_pos;
            if let Some(stripped) = raw_line.strip_suffix(b"\r") {
                raw_line = stripped;
            }
            if raw_line.is_empty() || raw_line[0] == b'#' {
                continue;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 {
                continue;
            }
            if cols[0].is_empty() || cols[1].is_empty() {
                continue;
            }
            let Some(commits) = parse_i32_strict(cols[2]) else {
                continue;
            };
            let Some(last_time) = parse_i64_strict(cols[3]) else {
                continue;
            };
            let deleted = cols.len() >= 5 && (cols[4] == "1" || cols[4] == "true");
            out.push(JaLearnedEntry {
                reading: cols[0].to_owned(),
                surface: cols[1].to_owned(),
                commits,
                last_time,
                deleted,
            });
        }
        out
    }

    pub fn parse_mozc_learned_txt(content: &str) -> Vec<JaLearnedEntry> {
        Self::parse_mozc_learned_txt_bytes(content.as_bytes())
    }

    pub fn parse_mozc_learned_txt_bytes(mut content: &[u8]) -> Vec<JaLearnedEntry> {
        let mut out = Vec::new();
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        let Some(rest) = content.strip_prefix(Self::MOZC_LEARNED_HEADER.as_bytes()) else {
            return out;
        };
        content = rest;
        let mut pos = 0usize;
        while pos < content.len() {
            let Some(rel) = content[pos..].iter().position(|&b| b == b'\n') else {
                break; // incomplete trailing line ignored
            };
            let mut raw_line = &content[pos..pos + rel];
            pos += rel + 1;
            if let Some(stripped) = raw_line.strip_suffix(b"\r") {
                raw_line = stripped;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() != 3 || cols[0].is_empty() || cols[1].is_empty() {
                continue;
            }
            let Some(t) = parse_i64_strict(cols[2]) else {
                continue;
            };
            out.push(JaLearnedEntry {
                reading: cols[0].to_owned(),
                surface: cols[1].to_owned(),
                commits: 1,
                last_time: t,
                deleted: false,
            });
        }
        out
    }

    pub fn format_learned_tsv(entries: &[JaLearnedEntry]) -> String {
        let mut out = String::with_capacity(Self::HEADER.len() + entries.len() * 48);
        out.push_str(Self::HEADER);
        for e in entries {
            out.push_str(&sanitize_field(&e.reading));
            out.push('\t');
            out.push_str(&sanitize_field(&e.surface));
            out.push('\t');
            out.push_str(&e.commits.to_string());
            out.push('\t');
            out.push_str(&e.last_time.to_string());
            out.push('\t');
            out.push(if e.deleted { '1' } else { '0' });
            out.push('\n');
        }
        out
    }

    pub fn parse_forgotten(content: &str) -> JaForgottenState {
        Self::parse_forgotten_bytes(content.as_bytes())
    }

    pub fn parse_forgotten_bytes(mut content: &[u8]) -> JaForgottenState {
        let mut st = JaForgottenState::default();
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        let mut first = true;
        let mut pos = 0usize;
        while pos < content.len() {
            let (mut raw_line, next_pos) = match content[pos..].iter().position(|&b| b == b'\n') {
                Some(rel) => (&content[pos..pos + rel], pos + rel + 1),
                None => (&content[pos..], content.len()),
            };
            pos = next_pos;
            if let Some(stripped) = raw_line.strip_suffix(b"\r") {
                raw_line = stripped;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                first = false;
                continue;
            };
            if first {
                first = false;
                if let Some(t) = parse_i64_strict(line) {
                    st.here = t;
                }
            } else if let Some((dev, ts)) = line.split_once('\t') {
                if !dev.is_empty() {
                    if let Some(t) = parse_i64_strict(ts) {
                        st.devices.insert(dev.to_owned(), t);
                    }
                }
            }
        }
        st
    }

    pub fn format_forgotten(state: &JaForgottenState) -> String {
        let mut out = format!("{}\n", state.here);
        for (dev, t) in &state.devices {
            out.push_str(&sanitize_field(dev));
            out.push('\t');
            out.push_str(&t.to_string());
            out.push('\n');
        }
        out
    }

    pub fn parse_pos_type(pos_text: &str) -> u16 {
        let pos_text = trim_view(pos_text);
        if pos_text.is_empty() {
            return POS_NOUN;
        }
        if let Some(num) = parse_i32_strict(pos_text) {
            if (0..=44).contains(&num) {
                return num as u16;
            }
        }
        match pos_text {
            // Japanese Mozc / MS-IME / ATOK / Kotoeri labels
            "品詞なし" | "NO_POS" => 0,
            "名詞" | "普通名詞" | "NOUN" => 1,
            "短縮よみ" | "ABBREVIATION" => 2,
            "サジェストのみ" | "SUGGESTION_ONLY" => 3,
            "固有名詞" | "PROPER_NOUN" => 4,
            "人名" | "PERSONAL_NAME" => 5,
            "姓" | "FAMILY_NAME" => 6,
            "名" | "FIRST_NAME" => 7,
            "組織" | "ORGANIZATION_NAME" => 8,
            "地名" | "地名その他" | "PLACE_NAME" => 9,
            "名詞サ変" | "さ変名詞" | "サ変名詞" | "SA_IRREGULAR_CONJUGATION_NOUN" => 10,
            "名詞形動" | "形容動詞" | "ADJECTIVE_VERBAL_NOUN" => 11,
            "数" | "NUMBER" => 12,
            "アルファベット" | "ALPHABET" => 13,
            "記号" | "SYMBOL" => 14,
            "顔文字" | "EMOTICON" => 15,
            "副詞" | "ADVERB" => 16,
            "連体詞" | "PRENOUN_ADJECTIVAL" => 17,
            "接続詞" | "CONJUNCTION" => 18,
            "感動詞" | "INTERJECTION" => 19,
            "接頭語" | "PREFIX" => 20,
            "助数詞" | "COUNTER_SUFFIX" => 21,
            "接尾一般" | "接尾語" | "GENERIC_SUFFIX" => 22,
            "接尾人名" | "PERSON_NAME_SUFFIX" => 23,
            "接尾地名" | "PLACE_NAME_SUFFIX" => 24,
            "動詞ワ行五段" => 25,
            "動詞カ行五段" => 26,
            "動詞サ行五段" => 27,
            "動詞タ行五段" => 28,
            "動詞ナ行五段" => 29,
            "動詞マ行五段" => 30,
            "動詞ラ行五段" => 31,
            "動詞ガ行五段" => 32,
            "動詞バ行五段" => 33,
            "動詞ハ行四段" => 34,
            "動詞一段" => 35,
            "動詞カ変" => 36,
            "動詞サ変" => 37,
            "動詞ザ変" => 38,
            "動詞ラ変" => 39,
            "形容詞" | "ADJECTIVE" => 40,
            "終助詞" | "SENTENCE_ENDING_PARTICLE" => 41,
            "句読点" | "PUNCTUATION" => 42,
            "独立語" | "FREE_STANDING_WORD" => 43,
            "抑制単語" | "SUPPRESSION_WORD" => 44,
            _ => {
                if pos_text.contains("抑制") {
                    POS_SUPPRESSION_WORD
                } else if pos_text.contains("顔文字") {
                    15
                } else if pos_text.contains("人名") {
                    5
                } else if pos_text.contains("地名") {
                    9
                } else if pos_text.contains("組織") || pos_text.contains("団体") {
                    8
                } else if pos_text.contains("固有") {
                    4
                } else if pos_text.contains("短縮") {
                    2
                } else if pos_text.contains("副詞") {
                    16
                } else {
                    POS_NOUN
                }
            }
        }
    }

    pub fn parse_user_dict_text(raw_content: &str) -> Vec<JaUserWord> {
        Self::parse_user_dict_bytes(raw_content.as_bytes())
    }

    pub fn parse_user_dict_bytes(raw_content: &[u8]) -> Vec<JaUserWord> {
        let mut out = Vec::new();
        let decoded = normalize_user_dict_encoding(raw_content);
        for line in decoded.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.is_empty()
                || line.starts_with('#')
                || line.starts_with('!')
                || line.starts_with("//")
            {
                continue;
            }
            let (reading, surface, pos_str, comment) = if line.contains('\t') {
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() < 2 {
                    continue;
                }
                (
                    trim_view(cols[0]).to_owned(),
                    trim_view(cols[1]).to_owned(),
                    if cols.len() >= 3 {
                        trim_view(cols[2]).to_owned()
                    } else {
                        String::new()
                    },
                    if cols.len() >= 4 {
                        trim_view(cols[3]).to_owned()
                    } else {
                        String::new()
                    },
                )
            } else if line.contains(',') {
                let cols = parse_csv_line(line);
                if cols.len() < 2 {
                    continue;
                }
                (
                    trim_view(&cols[0]).to_owned(),
                    trim_view(&cols[1]).to_owned(),
                    if cols.len() >= 3 {
                        trim_view(&cols[2]).to_owned()
                    } else {
                        String::new()
                    },
                    if cols.len() >= 4 {
                        trim_view(&cols[3]).to_owned()
                    } else {
                        String::new()
                    },
                )
            } else {
                continue;
            };
            if reading.is_empty() || surface.is_empty() {
                continue;
            }
            out.push(JaUserWord {
                reading: katakana_to_hiragana(&reading),
                surface,
                pos_type: Self::parse_pos_type(&pos_str),
                comment,
                my_word: false,
            });
        }
        out
    }

    pub fn parse_mozc_user_dictionary_db(bytes: &[u8]) -> Vec<MozcProtoDict> {
        let mut result = Vec::new();
        let Some(root_fields) = parse_proto_fields(bytes) else {
            return result;
        };
        for rf in root_fields {
            if rf.number != 2 || rf.wire_type != 2 {
                continue;
            }
            let Some(dict_fields) = parse_proto_fields(rf.bytes) else {
                continue;
            };
            let mut dict = MozcProtoDict::default();
            for df in dict_fields {
                if df.number == 3 && df.wire_type == 2 {
                    dict.name = String::from_utf8_lossy(df.bytes).into_owned();
                } else if df.number == 4 && df.wire_type == 2 {
                    let Some(entry_fields) = parse_proto_fields(df.bytes) else {
                        continue;
                    };
                    let mut w = JaUserWord::default();
                    for ef in entry_fields {
                        if ef.number == 1 && ef.wire_type == 2 {
                            w.reading = katakana_to_hiragana(&String::from_utf8_lossy(ef.bytes));
                        } else if ef.number == 2 && ef.wire_type == 2 {
                            w.surface = String::from_utf8_lossy(ef.bytes).into_owned();
                        } else if ef.number == 4 && ef.wire_type == 2 {
                            w.comment = String::from_utf8_lossy(ef.bytes).into_owned();
                        } else if ef.number == 5 && ef.wire_type == 0 && ef.varint <= 44 {
                            w.pos_type = ef.varint as u16;
                        }
                    }
                    if !w.reading.is_empty() && !w.surface.is_empty() {
                        dict.entries.push(w);
                    }
                }
            }
            result.push(dict);
        }
        result
    }

    pub fn parse_mozc_config_half_width_space(bytes: &[u8]) -> Option<bool> {
        let fields = parse_proto_fields(bytes)?;
        let mut res = None;
        for f in fields {
            if f.number == 47 && f.wire_type == 0 {
                res = Some(f.varint == 2);
            }
        }
        res
    }

    // --- Legacy Mozc Migration ---

    fn load_migrated_prefs(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let Ok(Some(bytes)) = read_file_bytes(&Path::new(&self.user_dir).join("ja_migrated.stamp"))
        else {
            return;
        };
        let mut content = bytes.as_slice();
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        for raw_line in content.split(|&b| b == b'\n') {
            let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if raw_line == b"half_width_space=1" {
                self.migrated_half_width_space = Some(true);
            } else if raw_line == b"half_width_space=0" {
                self.migrated_half_width_space = Some(false);
            }
        }
    }

    fn migrate_from_legacy_mozc(&mut self) {
        let udir = Path::new(&self.user_dir);
        let stamp = udir.join("ja_migrated.stamp");
        if stamp.exists() {
            return;
        }
        let mdir = Path::new(&self.legacy_mozc_dir);
        if !mdir.is_dir() {
            return;
        }
        if fs::create_dir_all(udir).is_err() {
            return;
        }

        let mut all_ok = true;

        // 1. Migrate mozc_learned.forgotten
        let mut fstate = JaForgottenState::default();
        let legacy_forgotten = mdir.join("mozc_learned.forgotten");
        match fs::metadata(&legacy_forgotten) {
            Ok(_) => match read_file_bytes(&legacy_forgotten) {
                Ok(Some(fbuf)) => {
                    fstate = Self::parse_forgotten_bytes(&fbuf);
                    let dst_forg = udir.join("ja_learned.forgotten");
                    if !dst_forg.exists() {
                        all_ok &=
                            atomic_write_bytes(&dst_forg, Self::format_forgotten(&fstate).as_bytes());
                    }
                }
                _ => all_ok = false,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => all_ok = false,
        }

        // 2. Migrate own mozc_learned.txt -> ja_learned.tsv
        let dst_learned = udir.join("ja_learned.tsv");
        if !dst_learned.exists() {
            let legacy_learned = mdir.join("mozc_learned.txt");
            match fs::metadata(&legacy_learned) {
                Ok(_) => match read_file_bytes(&legacy_learned) {
                    Ok(Some(lbuf)) => {
                        let mut local_merged: BTreeMap<(String, String), JaLearnedEntry> =
                            BTreeMap::new();
                        for e in Self::parse_mozc_learned_txt_bytes(&lbuf) {
                            if fstate.here > 0 && e.last_time <= fstate.here {
                                continue;
                            }
                            let key = (e.reading.clone(), e.surface.clone());
                            match local_merged.get_mut(&key) {
                                None => {
                                    local_merged.insert(key, e);
                                }
                                Some(cur) => {
                                    cur.commits = cur.commits.saturating_add(e.commits);
                                    cur.last_time = cur.last_time.max(e.last_time);
                                }
                            }
                        }
                        if !local_merged.is_empty() {
                            let list: Vec<JaLearnedEntry> = local_merged.into_values().collect();
                            all_ok &= atomic_write_bytes(
                                &dst_learned,
                                Self::format_learned_tsv(&list).as_bytes(),
                            );
                        }
                    }
                    _ => all_ok = false,
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => all_ok = false,
            }
        }

        // Preserve remote mozc_learned/<dev>.txt per device
        let others_dir = mdir.join("mozc_learned");
        if others_dir.is_dir() {
            let dst_others = udir.join("mozc_learned");
            match fs::read_dir(&others_dir) {
                Ok(entries) => {
                    for ent in entries {
                        let Ok(de) = ent else {
                            all_ok = false;
                            continue;
                        };
                        let p = de.path();
                        if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("txt") {
                            continue;
                        }
                        let dst_file = dst_others.join(de.file_name());
                        if dst_file.exists() {
                            continue;
                        }
                        match read_file_bytes(&p) {
                            Ok(Some(obuf)) => {
                                all_ok &= atomic_write_bytes(&dst_file, &obuf);
                            }
                            _ => all_ok = false,
                        }
                    }
                }
                Err(_) => all_ok = false,
            }
        }

        // 3. Migrate user_dictionary.db
        let legacy_udb = mdir.join("user_dictionary.db");
        match fs::metadata(&legacy_udb) {
            Ok(_) => match read_file_bytes(&legacy_udb) {
                Ok(Some(udb)) => {
                    if !udb.is_empty() {
                        let dicts = Self::parse_mozc_user_dictionary_db(&udb);
                        let mut my_lines = String::new();
                        let mut imported_lines = String::new();
                        for d in dicts {
                            let is_ours = d.name == "SebType" || d.name == "SebType sync";
                            let dst = if is_ours {
                                &mut my_lines
                            } else {
                                &mut imported_lines
                            };
                            for w in d.entries {
                                dst.push_str(&sanitize_field(&w.reading));
                                dst.push('\t');
                                dst.push_str(&sanitize_field(&w.surface));
                                dst.push('\t');
                                dst.push_str(&w.pos_type.to_string());
                                if !w.comment.is_empty() {
                                    dst.push('\t');
                                    dst.push_str(&sanitize_field(&w.comment));
                                }
                                dst.push('\n');
                            }
                        }
                        let dst_my = udir.join("ja_my_words.tsv");
                        if !my_lines.is_empty() && !dst_my.exists() {
                            all_ok &= atomic_write_bytes(&dst_my, my_lines.as_bytes());
                        }
                        let dst_imp = udir.join("ja_imported").join("mozc_migrated.tsv");
                        if !imported_lines.is_empty() && !dst_imp.exists() {
                            all_ok &= atomic_write_bytes(&dst_imp, imported_lines.as_bytes());
                        }
                    }
                }
                _ => all_ok = false,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => all_ok = false,
        }

        // 4. Read config1.db space_character_form
        let legacy_cfg = mdir.join("config1.db");
        match fs::metadata(&legacy_cfg) {
            Ok(_) => match read_file_bytes(&legacy_cfg) {
                Ok(Some(cfg)) => {
                    if !cfg.is_empty() {
                        self.migrated_half_width_space =
                            Self::parse_mozc_config_half_width_space(&cfg);
                    }
                }
                _ => all_ok = false,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => all_ok = false,
        }

        if !all_ok {
            return;
        }

        let mut stamp_text = String::from("migrated=1\n");
        if let Some(hw) = self.migrated_half_width_space {
            stamp_text.push_str(if hw {
                "half_width_space=1\n"
            } else {
                "half_width_space=0\n"
            });
        }
        let _ = atomic_write_bytes(&stamp, stamp_text.as_bytes());
    }

    // --- Runtime Operations ---

    pub fn reload(&mut self) {
        let Ok(_lock) = ProfileLock::acquire(&self.user_dir) else {
            return;
        };
        // Flush dirty in-memory bigrams before clearing so reloads never drop unsaved transitions.
        if self.bigrams_dirty && !self.user_dir.is_empty() {
            self.save_bigrams();
        }
        let keep_pending_bigrams = self.bigrams_dirty;
        let pending_bigrams = if keep_pending_bigrams {
            std::mem::take(&mut self.bigrams)
        } else {
            BTreeMap::new()
        };

        self.own.clear();
        self.own_dirty = false;
        self.pending_rollback_keys.clear();
        self.synced.clear();
        self.user_words.clear();
        self.bigrams.clear();
        self.bigrams_dirty = false;
        self.wal_writes = 0;
        self.dir_created = false;

        if self.user_dir.is_empty() {
            self.forgotten = JaForgottenState::default();
            if keep_pending_bigrams {
                self.bigrams = pending_bigrams;
                self.bigrams_dirty = true;
            }
            self.rebuild_index();
            return;
        }

        let udir = PathBuf::from(&self.user_dir);

        // 1. Forgotten watermarks: read into a local result first so transient I/O errors
        //    preserve existing in-memory watermarks instead of reviving forgotten words.
        match read_file_bytes(&udir.join("ja_learned.forgotten")) {
            Ok(Some(fbuf)) => {
                self.forgotten = Self::parse_forgotten_bytes(&fbuf);
            }
            Ok(None) => {
                self.forgotten = JaForgottenState::default();
            }
            Err(_) => {}
        }

        // 2. Own ja_learned.tsv + ja_learned.wal (raw bytes, line-by-line)
        let apply_own = |own: &mut BTreeMap<(String, String), JaLearnedEntry>,
                         items: Vec<JaLearnedEntry>| {
            for e in items {
                let key = (e.reading.clone(), e.surface.clone());
                match own.get_mut(&key) {
                    None => {
                        own.insert(key, e);
                    }
                    Some(cur) => {
                        if e.last_time >= cur.last_time {
                            *cur = e;
                        }
                    }
                }
            }
        };

        if let Ok(Some(buf)) = read_file_bytes(&udir.join("ja_learned.tsv")) {
            apply_own(&mut self.own, Self::parse_learned_tsv_bytes(&buf, false));
        }
        if let Ok(Some(buf)) = read_file_bytes(&udir.join("ja_learned.wal")) {
            // WAL ignores an incomplete trailing line without '\n' (crash safety).
            let wal_items = Self::parse_learned_tsv_bytes(&buf, true);
            self.wal_writes = wal_items.len() as i32;
            apply_own(&mut self.own, wal_items);
        }

        // 3. Other devices' synced records (follows symlinked dirs and files via Path::is_dir/is_file)
        let sync_dir = udir.join("ja_learned");
        if sync_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&sync_dir) {
                for ent in entries.flatten() {
                    let p = ent.path();
                    if !p.is_file() {
                        continue;
                    }
                    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                    if ext != "tsv" && ext != "txt" {
                        continue;
                    }
                    let Ok(Some(sbuf)) = read_file_bytes(&p) else {
                        continue;
                    };
                    let Some(dev) = p.file_stem().and_then(|s| s.to_str()).map(str::to_owned)
                    else {
                        continue;
                    };
                    let sv = sbuf.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&sbuf);
                    let parsed = if ext == "tsv" || sv.starts_with(Self::HEADER.as_bytes()) {
                        Self::parse_learned_tsv_bytes(&sbuf, false)
                    } else {
                        Self::parse_mozc_learned_txt_bytes(&sbuf)
                    };
                    self.synced.insert(dev, parsed);
                }
            }
        }
        let legacy_sync_dir = udir.join("mozc_learned");
        if legacy_sync_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&legacy_sync_dir) {
                for ent in entries.flatten() {
                    let p = ent.path();
                    if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("txt") {
                        continue;
                    }
                    let Some(dev) = p.file_stem().and_then(|s| s.to_str()).map(str::to_owned)
                    else {
                        continue;
                    };
                    if self.synced.contains_key(&dev) {
                        continue;
                    }
                    if let Ok(Some(sbuf)) = read_file_bytes(&p) {
                        self.synced
                            .insert(dev, Self::parse_mozc_learned_txt_bytes(&sbuf));
                    }
                }
            }
        }

        // 4. Static user dictionaries & bigrams
        self.load_user_word_files();
        if keep_pending_bigrams {
            self.bigrams = pending_bigrams;
            self.bigrams_dirty = true;
        } else {
            self.load_bigrams();
        }
        self.rebuild_index();
    }

    fn load_user_word_files(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let udir = Path::new(&self.user_dir);

        if let Ok(Some(buf)) = read_file_bytes(&udir.join("ja_my_words.tsv")) {
            for mut w in Self::parse_user_dict_bytes(&buf) {
                w.my_word = true;
                self.user_words.push(w);
            }
        }

        let imp_dir = udir.join("ja_imported");
        if imp_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&imp_dir) {
                let mut files: Vec<PathBuf> = entries
                    .flatten()
                    .map(|de| de.path())
                    .filter(|p| p.is_file())
                    .collect();
                files.sort();
                for fp in files {
                    let Ok(Some(ibuf)) = read_file_bytes(&fp) else {
                        continue;
                    };
                    for mut w in Self::parse_user_dict_bytes(&ibuf) {
                        w.my_word = false;
                        self.user_words.push(w);
                    }
                }
            }
        }
    }

    fn load_bigrams(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let Ok(Some(buf)) = read_file_bytes(&Path::new(&self.user_dir).join("ja_bigrams.tsv"))
        else {
            return;
        };
        let mut content = buf.as_slice();
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        for raw_line in content.split(|&b| b == b'\n') {
            let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if raw_line.is_empty() || raw_line[0] == b'#' {
                continue;
            }
            let Ok(line) = std::str::from_utf8(raw_line) else {
                continue;
            };
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 || cols[0].is_empty() || cols[1].is_empty() {
                continue;
            }
            let (Some(commits), Some(t)) = (parse_i32_strict(cols[2]), parse_i64_strict(cols[3]))
            else {
                continue;
            };
            self.bigrams
                .entry(cols[0].to_owned())
                .or_default()
                .insert(
                    cols[1].to_owned(),
                    BigramVal {
                        commits,
                        last_time: t,
                    },
                );
        }
    }

    fn save_bigrams(&mut self) {
        if self.user_dir.is_empty() || !self.bigrams_dirty {
            return;
        }
        struct Row {
            prev: String,
            next: String,
            commits: i32,
            last_time: i64,
        }
        let mut rows = Vec::new();
        for (p, mp) in &self.bigrams {
            for (n, val) in mp {
                rows.push(Row {
                    prev: p.clone(),
                    next: n.clone(),
                    commits: val.commits,
                    last_time: val.last_time,
                });
            }
        }
        if rows.len() > Self::MAX_BIGRAMS {
            rows.sort_by(|a, b| {
                b.last_time
                    .cmp(&a.last_time)
                    .then_with(|| b.commits.cmp(&a.commits))
            });
            rows.truncate(Self::MAX_BIGRAMS);
        }
        let mut out = String::from("# SebType ja_bigrams 1\n");
        for r in rows {
            out.push_str(&sanitize_field(&r.prev));
            out.push('\t');
            out.push_str(&sanitize_field(&r.next));
            out.push('\t');
            out.push_str(&r.commits.to_string());
            out.push('\t');
            out.push_str(&r.last_time.to_string());
            out.push('\n');
        }
        if atomic_write_bytes(&Path::new(&self.user_dir).join("ja_bigrams.tsv"), out.as_bytes()) {
            self.bigrams_dirty = false;
        }
    }

    fn append_wal(&mut self, e: &JaLearnedEntry) {
        if self.user_dir.is_empty() {
            return;
        }
        let udir = PathBuf::from(&self.user_dir);
        if !self.dir_created {
            if fs::create_dir_all(&udir).is_err() {
                return;
            }
            self.dir_created = true;
        }
        let Ok(_lock) = ProfileLock::acquire(&self.user_dir) else {
            return;
        };
        let wal_path = udir.join("ja_learned.wal");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&wal_path)
            .or_else(|_| {
                fs::create_dir_all(&udir)?;
                let res = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .open(&wal_path);
                if res.is_ok() {
                    self.dir_created = true;
                }
                res
            });
        let Ok(mut f) = file else {
            return;
        };
        // If a previous crash truncated the WAL mid-line without a trailing '\n', truncate back
        // to the last complete '\n' under the profile lock so the damaged tail is neither revived
        // as a 4-column record nor concatenated onto this new valid record.
        if let Ok(len) = f.seek(SeekFrom::End(0)) {
            if len > 0 && f.seek(SeekFrom::End(-1)).is_ok() {
                let mut last = [0u8; 1];
                if matches!(f.read_exact(&mut last), Ok(()) if last[0] != b'\n') {
                    let mut trim_to = 0u64;
                    let mut pos = len;
                    let mut chunk = [0u8; 4096];
                    while pos > 0 {
                        let read_len = (pos as usize).min(chunk.len());
                        pos -= read_len as u64;
                        if f.seek(SeekFrom::Start(pos)).is_err()
                            || f.read_exact(&mut chunk[..read_len]).is_err()
                        {
                            trim_to = len;
                            break;
                        }
                        if let Some(rel) = chunk[..read_len].iter().rposition(|&b| b == b'\n') {
                            trim_to = pos + rel as u64 + 1;
                            break;
                        }
                    }
                    if trim_to < len {
                        let _ = f.set_len(trim_to);
                    }
                }
            }
        }
        if f.seek(SeekFrom::End(0)).is_err() {
            return;
        }
        let line = format!(
            "{}\t{}\t{}\t{}\t{}\n",
            sanitize_field(&e.reading),
            sanitize_field(&e.surface),
            e.commits,
            e.last_time,
            if e.deleted { '1' } else { '0' }
        );
        let wrote_ok = if f.write_all(line.as_bytes()).is_ok() {
            let _ = f.flush();
            true
        } else {
            false
        };
        drop(f);
        if wrote_ok {
            self.wal_writes += 1;
            #[cfg(not(target_os = "android"))]
            if self.wal_writes >= Self::COMPACT_THRESHOLD {
                self.save_locked();
            }
        }
    }

    pub fn save(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let needs_own =
            self.own_dirty || self.wal_writes > 0 || !self.pending_rollback_keys.is_empty();
        if !needs_own && !self.bigrams_dirty {
            return;
        }
        let udir = Path::new(&self.user_dir);
        if !udir.exists() && fs::create_dir_all(udir).is_err() {
            return;
        }
        let Ok(_lock) = ProfileLock::acquire(&self.user_dir) else {
            return;
        };
        self.save_locked();
    }

    fn save_locked(&mut self) {
        if self.user_dir.is_empty() {
            return;
        }
        let udir = PathBuf::from(&self.user_dir);
        let tsv = udir.join("ja_learned.tsv");
        let wal = udir.join("ja_learned.wal");
        let needs_own =
            self.own_dirty || self.wal_writes > 0 || !self.pending_rollback_keys.is_empty();
        if needs_own {
            let forg_res = read_file_bytes(&udir.join("ja_learned.forgotten"));
            let tsv_res = read_file_bytes(&tsv);
            let wal_res = read_file_bytes(&wal);
            if let (Ok(forg_opt), Ok(tsv_opt), Ok(wal_opt)) = (forg_res, tsv_res, wal_res) {
                let now = self.now_sec();
                let max_valid_time = now.saturating_add(Self::MAX_FUTURE_SKEW);
                let mut effective_forgotten_here = if self.forgotten.here <= max_valid_time {
                    self.forgotten.here.max(0)
                } else {
                    0
                };
                let mut merged_from_disk = false;
                if let Some(fbuf) = forg_opt {
                    let disk_forg = Self::parse_forgotten_bytes(&fbuf);
                    if disk_forg.here <= max_valid_time && disk_forg.here > effective_forgotten_here
                    {
                        effective_forgotten_here = disk_forg.here;
                        self.forgotten.here = disk_forg.here;
                        merged_from_disk = true;
                    }
                }

                // Reconcile any concurrent instance's on-disk TSV + WAL entries under the lock
                // before compacting and removing the WAL.
                let mut disk_own: BTreeMap<(String, String), JaLearnedEntry> = BTreeMap::new();
                let apply_disk = |dst: &mut BTreeMap<(String, String), JaLearnedEntry>,
                                  items: Vec<JaLearnedEntry>| {
                    for e in items {
                        let key = (e.reading.clone(), e.surface.clone());
                        match dst.get_mut(&key) {
                            None => {
                                dst.insert(key, e);
                            }
                            Some(cur) => {
                                if e.last_time >= cur.last_time {
                                    *cur = e;
                                }
                            }
                        }
                    }
                };
                if let Some(buf) = tsv_opt {
                    apply_disk(&mut disk_own, Self::parse_learned_tsv_bytes(&buf, false));
                }
                if let Some(buf) = wal_opt {
                    apply_disk(&mut disk_own, Self::parse_learned_tsv_bytes(&buf, true));
                }

                if effective_forgotten_here > 0 {
                    let before = self.own.len();
                    self.own
                        .retain(|_, e| e.last_time > effective_forgotten_here);
                    if self.own.len() != before {
                        merged_from_disk = true;
                    }
                }
                for (key, e) in disk_own {
                    if self.pending_rollback_keys.contains(&key) {
                        continue;
                    }
                    if effective_forgotten_here > 0 && e.last_time <= effective_forgotten_here {
                        continue;
                    }
                    match self.own.get_mut(&key) {
                        None => {
                            self.own.insert(key, e);
                            merged_from_disk = true;
                        }
                        Some(cur) => {
                            if e.last_time > cur.last_time
                                || (e.last_time == cur.last_time
                                    && !cur.deleted
                                    && (e.deleted || e.commits > cur.commits))
                            {
                                *cur = e;
                                merged_from_disk = true;
                            }
                        }
                    }
                }

                let mut entries: Vec<JaLearnedEntry> = self.own.values().cloned().collect();
                if entries.len() > Self::MAX_LEARNED {
                    entries.sort_by(|a, b| {
                        b.last_time
                            .cmp(&a.last_time)
                            .then_with(|| b.commits.cmp(&a.commits))
                    });
                    entries.truncate(Self::MAX_LEARNED);
                    self.own.clear();
                    for e in &entries {
                        self.own
                            .insert((e.reading.clone(), e.surface.clone()), e.clone());
                    }
                    merged_from_disk = true;
                }
                entries.sort_by(|a, b| {
                    a.reading
                        .cmp(&b.reading)
                        .then_with(|| a.surface.cmp(&b.surface))
                });
                if atomic_write_bytes(&tsv, Self::format_learned_tsv(&entries).as_bytes()) {
                    let _ = fs::remove_file(&wal);
                    self.wal_writes = 0;
                    self.own_dirty = false;
                    self.pending_rollback_keys.clear();
                    if merged_from_disk {
                        self.rebuild_index();
                    }
                }
            }
        }
        self.save_bigrams();
    }

    pub fn learn(
        &mut self,
        reading: &str,
        surface: &str,
        learning: bool,
        undo_out: Option<&mut LearnUndoRecord>,
    ) {
        if !learning || reading.is_empty() || surface.is_empty() {
            return;
        }
        let r = katakana_to_hiragana(reading);
        let s = surface.to_owned();
        let key = (r.clone(), s.clone());
        let prev = self.own.get(&key).cloned();
        if let Some(u) = undo_out {
            u.reading = r.clone();
            u.surface = s.clone();
            u.had_prev = prev.is_some();
            if let Some(ref pe) = prev {
                u.prev_entry = pe.clone();
            } else {
                u.prev_entry = JaLearnedEntry::default();
            }
        }
        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let mut ts = now;
        if self.forgotten.here > 0 && self.forgotten.here < max_stamp && ts <= self.forgotten.here {
            ts = self.forgotten.here.saturating_add(1);
        }
        let entry = self.own.entry(key).or_default();
        if entry.deleted && entry.last_time <= max_stamp && ts <= entry.last_time {
            ts = entry.last_time.saturating_add(1);
        }
        ts = ts.min(max_stamp);
        entry.reading = r.clone();
        entry.surface = s.clone();
        entry.commits = if entry.deleted {
            1
        } else {
            entry.commits.saturating_add(1)
        };
        entry.last_time = ts;
        entry.deleted = false;
        let entry_clone = entry.clone();
        self.own_dirty = true;
        self.pending_rollback_keys.remove(&(r.clone(), s));
        self.append_wal(&entry_clone);
        self.rebuild_reading(&r);
    }

    pub fn learn_transition(
        &mut self,
        prev_surface: &str,
        next_surface: &str,
        learning: bool,
        undo_out: Option<&mut TransitionUndoRecord>,
    ) {
        if !learning || prev_surface.is_empty() || next_surface.is_empty() {
            return;
        }
        if let Some(u) = undo_out {
            u.prev_surface = prev_surface.to_owned();
            u.next_surface = next_surface.to_owned();
        }
        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let mut ts = now;
        if self.forgotten.here > 0 && self.forgotten.here < max_stamp && ts <= self.forgotten.here {
            ts = self.forgotten.here.saturating_add(1);
        }
        let val = self
            .bigrams
            .entry(prev_surface.to_owned())
            .or_default()
            .entry(next_surface.to_owned())
            .or_default();
        val.commits = val.commits.saturating_add(1);
        val.last_time = ts.min(max_stamp);
        self.bigrams_dirty = true;
    }

    pub fn rollback_learn(
        &mut self,
        learns: &[LearnUndoRecord],
        transitions: &[TransitionUndoRecord],
    ) {
        if learns.is_empty() && transitions.is_empty() {
            return;
        }
        let mut dirty_readings = BTreeSet::new();
        for rec in learns.iter().rev() {
            let key = (rec.reading.clone(), rec.surface.clone());
            if rec.had_prev {
                self.own.insert(key.clone(), rec.prev_entry.clone());
            } else {
                self.own.remove(&key);
            }
            self.pending_rollback_keys.insert(key);
            self.own_dirty = true;
            dirty_readings.insert(rec.reading.clone());
        }
        for rec in transitions.iter().rev() {
            let remove_prev = if let Some(inner) = self.bigrams.get_mut(&rec.prev_surface) {
                if let Some(val) = inner.get_mut(&rec.next_surface) {
                    if val.commits > 1 {
                        val.commits -= 1;
                    } else {
                        inner.remove(&rec.next_surface);
                    }
                    self.bigrams_dirty = true;
                }
                inner.is_empty()
            } else {
                false
            };
            if remove_prev {
                self.bigrams.remove(&rec.prev_surface);
            }
        }
        for r in &dirty_readings {
            self.rebuild_reading(r);
        }
        if !self.user_dir.is_empty() {
            self.save();
        }
    }

    pub fn remove_learned(&mut self, reading: &str, surface: &str) -> bool {
        if reading.is_empty() || surface.is_empty() {
            return false;
        }
        let r = katakana_to_hiragana(reading);
        let s = surface.to_owned();
        let mut found_learned = false;
        let mut existing_time = 0i64;
        if let Some(list) = self.by_reading.get(&r) {
            for m in list {
                if m.surface == s && m.learned && !m.my_word {
                    found_learned = true;
                    existing_time = m.last_time;
                    break;
                }
            }
        }
        if !found_learned {
            return false;
        }
        let now = self.now_sec();
        let max_stamp = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let mut ts = now;
        if self.forgotten.here > 0 && self.forgotten.here < max_stamp && ts <= self.forgotten.here {
            ts = self.forgotten.here.saturating_add(1);
        }
        if existing_time <= max_stamp {
            ts = ts.max(existing_time);
        }
        ts = ts.min(max_stamp);
        let entry = JaLearnedEntry {
            reading: r.clone(),
            surface: s.clone(),
            commits: 0,
            last_time: ts,
            deleted: true,
        };
        self.own.insert((r.clone(), s.clone()), entry.clone());
        self.own_dirty = true;
        self.pending_rollback_keys.remove(&(r.clone(), s));
        self.append_wal(&entry);
        self.rebuild_reading(&r);
        true
    }

    pub fn forget(&mut self) {
        self.forget_error.clear();
        let _lock = match ProfileLock::acquire(&self.user_dir) {
            Ok(l) => l,
            Err(err) => {
                self.forget_error = format!("failed to lock profile: {err}");
                return;
            }
        };
        let now = self.now_sec();
        let max_valid_time = now.saturating_add(Self::MAX_FUTURE_SKEW);
        // Sanitize existing in-memory watermarks against future-skew so a corrupt i64::MAX
        // watermark cannot permanently suppress subsequent learning.
        let mut next_forgotten = JaForgottenState::default();
        if self.forgotten.here <= max_valid_time {
            next_forgotten.here = self.forgotten.here.max(0);
        }
        for (dev, &ts) in &self.forgotten.devices {
            if ts > 0 && ts <= max_valid_time {
                next_forgotten.devices.insert(dev.clone(), ts);
            }
        }

        if !self.user_dir.is_empty() {
            let forg_path = Path::new(&self.user_dir).join("ja_learned.forgotten");
            match read_file_bytes(&forg_path) {
                Ok(Some(fbuf)) => {
                    let disk_forg = Self::parse_forgotten_bytes(&fbuf);
                    if disk_forg.here <= max_valid_time {
                        next_forgotten.here = next_forgotten.here.max(disk_forg.here);
                    }
                    for (dev, ts) in disk_forg.devices {
                        if ts > 0 && ts <= max_valid_time {
                            let slot = next_forgotten.devices.entry(dev).or_insert(0);
                            *slot = (*slot).max(ts);
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    self.forget_error = format!("failed to read ja_learned.forgotten: {err}");
                    return;
                }
            }
        }

        let mut max_own_time = 0i64;
        for e in self.own.values() {
            if e.last_time <= max_valid_time {
                max_own_time = max_own_time.max(e.last_time);
            }
        }
        next_forgotten.here = next_forgotten.here.max(now).max(max_own_time);
        for (dev, items) in &self.synced {
            let mut latest = next_forgotten.devices.get(dev).copied().unwrap_or(0);
            for e in items {
                if e.last_time <= max_valid_time {
                    latest = latest.max(e.last_time);
                }
            }
            if latest > 0 {
                next_forgotten.devices.insert(dev.clone(), latest);
            }
        }

        // Persist watermarks BEFORE deleting local learned files (fail closed).
        if !self.user_dir.is_empty() {
            let forg_path = Path::new(&self.user_dir).join("ja_learned.forgotten");
            if !atomic_write_bytes(&forg_path, Self::format_forgotten(&next_forgotten).as_bytes()) {
                self.forget_error = "failed to write ja_learned.forgotten".to_owned();
                return;
            }
        }

        self.forgotten = next_forgotten;
        self.own.clear();
        self.own_dirty = false;
        self.pending_rollback_keys.clear();
        self.bigrams.clear();
        self.bigrams_dirty = false;
        self.wal_writes = 0;
        self.dir_created = false;

        if !self.user_dir.is_empty() {
            let udir = Path::new(&self.user_dir);
            let mut rm_file = |p: PathBuf| {
                if let Err(err) = fs::remove_file(&p) {
                    if err.kind() != std::io::ErrorKind::NotFound && self.forget_error.is_empty() {
                        self.forget_error = format!("failed to remove {}: {err}", p.display());
                    }
                }
            };
            rm_file(udir.join("ja_learned.tsv"));
            rm_file(udir.join("ja_learned.wal"));
            rm_file(udir.join("ja_bigrams.tsv"));
        }
        self.rebuild_index();
    }

    fn rebuild_index(&mut self) {
        self.by_reading.clear();
        self.ordered_by_reading.clear();
        self.suppressed.clear();
        self.synced_by_reading.clear();
        self.user_words_by_reading.clear();

        for (dev, items) in &self.synced {
            for e in items {
                self.synced_by_reading
                    .entry(e.reading.clone())
                    .or_default()
                    .push((dev.clone(), e.clone()));
            }
        }
        for w in &self.user_words {
            if w.pos_type == POS_SUPPRESSION_WORD {
                self.suppressed
                    .insert((w.reading.clone(), w.surface.clone()));
            } else {
                self.user_words_by_reading
                    .entry(w.reading.clone())
                    .or_default()
                    .push(w.clone());
            }
        }

        let mut readings = BTreeSet::new();
        for (r, _) in self.own.keys() {
            readings.insert(r.clone());
        }
        for r in self.synced_by_reading.keys() {
            readings.insert(r.clone());
        }
        for r in self.user_words_by_reading.keys() {
            readings.insert(r.clone());
        }
        for r in readings {
            self.rebuild_reading(&r);
        }
    }

    fn rebuild_reading(&mut self, reading: &str) {
        let now = self.now_sec();
        let max_valid_time = now.saturating_add(Self::MAX_FUTURE_SKEW);
        let valid_time = |t: i64| t >= Self::EARLIEST_TIME && t <= max_valid_time;

        #[derive(Default)]
        struct MergedState {
            live_commits: i32,
            max_live_time: i64,
            max_delete_time: i64,
        }
        let mut merged: BTreeMap<String, MergedState> = BTreeMap::new();

        let mut merge_one = |e: &JaLearnedEntry, cutoff: i64| {
            if !valid_time(e.last_time) {
                return;
            }
            if cutoff > 0 && e.last_time <= cutoff {
                return;
            }
            let st = merged.entry(e.surface.clone()).or_default();
            if e.deleted {
                st.max_delete_time = st.max_delete_time.max(e.last_time);
            } else {
                st.live_commits = st.live_commits.saturating_add(e.commits.max(1));
                st.max_live_time = st.max_live_time.max(e.last_time);
            }
        };

        for ((r, _), e) in self.own.range((reading.to_owned(), String::new())..) {
            if r != reading {
                break;
            }
            merge_one(e, self.forgotten.here);
        }
        if let Some(list) = self.synced_by_reading.get(reading) {
            for (dev, e) in list {
                let cutoff = self.forgotten.devices.get(dev).copied().unwrap_or(0);
                merge_one(e, cutoff);
            }
        }

        let mut vec: Vec<JaUserMatch> = Vec::new();
        for (surface, st) in merged {
            if st.live_commits <= 0 || st.max_delete_time >= st.max_live_time {
                continue;
            }
            vec.push(JaUserMatch {
                reading: reading.to_owned(),
                surface,
                comment: String::new(),
                pos_type: POS_NOUN,
                commits: st.live_commits,
                last_time: st.max_live_time,
                learned: true,
                my_word: false,
            });
        }

        if let Some(uwords) = self.user_words_by_reading.get(reading) {
            for w in uwords {
                let mut updated = false;
                for m in &mut vec {
                    if m.surface == w.surface {
                        m.pos_type = w.pos_type;
                        if !w.comment.is_empty() {
                            m.comment = w.comment.clone();
                        }
                        m.my_word = m.my_word || w.my_word;
                        updated = true;
                        break;
                    }
                }
                if !updated {
                    vec.push(JaUserMatch {
                        reading: w.reading.clone(),
                        surface: w.surface.clone(),
                        comment: w.comment.clone(),
                        pos_type: w.pos_type,
                        commits: if w.my_word { 5 } else { 1 },
                        last_time: 0,
                        learned: w.my_word,
                        my_word: w.my_word,
                    });
                }
            }
        }

        vec.retain(|m| !self.suppressed.contains(&(reading.to_owned(), m.surface.clone())));
        if vec.is_empty() {
            self.by_reading.remove(reading);
            self.ordered_by_reading.remove(reading);
            return;
        }
        vec.sort_by(|a, b| {
            b.my_word
                .cmp(&a.my_word)
                .then_with(|| b.last_time.cmp(&a.last_time))
                .then_with(|| b.commits.cmp(&a.commits))
                .then_with(|| a.surface.cmp(&b.surface))
        });
        self.by_reading.insert(reading.to_owned(), vec.clone());
        self.ordered_by_reading.insert(reading.to_owned(), vec);
    }

    pub fn lookup_exact(&self, reading: &str) -> Vec<JaUserMatch> {
        self.by_reading.get(reading).cloned().unwrap_or_default()
    }

    pub fn lookup_prefix(
        &self,
        reading_prefix: &str,
        max_results: usize,
        katakana_first: bool,
    ) -> Vec<JaUserMatch> {
        let mut out = Vec::new();
        if reading_prefix.is_empty() || max_results == 0 {
            return out;
        }
        let rank_order = |a: &JaUserMatch, b: &JaUserMatch| {
            b.my_word
                .cmp(&a.my_word)
                .then_with(|| b.last_time.cmp(&a.last_time))
                .then_with(|| b.commits.cmp(&a.commits))
                .then_with(|| a.reading.len().cmp(&b.reading.len()))
        };

        if katakana_first && has_kana_text(reading_prefix) {
            let exact_kata = hiragana_to_katakana(reading_prefix);
            let mut kata_out = Vec::new();
            let mut other_out = Vec::new();
            let cap = max_results.saturating_mul(4);
            for (k, v) in self.ordered_by_reading.range(reading_prefix.to_owned()..) {
                if !k.starts_with(reading_prefix) {
                    break;
                }
                for m in v {
                    if m.surface == exact_kata || is_katakana_text(&m.surface) {
                        if kata_out.len() < cap {
                            kata_out.push(m.clone());
                        }
                    } else if other_out.len() < cap {
                        other_out.push(m.clone());
                    }
                    if kata_out.len() >= cap {
                        break;
                    }
                }
                if kata_out.len() >= cap {
                    break;
                }
            }
            kata_out.sort_by(rank_order);
            other_out.sort_by(rank_order);
            out.reserve(max_results.min(kata_out.len() + other_out.len()));
            for m in kata_out {
                if out.len() >= max_results {
                    break;
                }
                out.push(m);
            }
            for m in other_out {
                if out.len() >= max_results {
                    break;
                }
                out.push(m);
            }
            return out;
        }

        let cap = max_results.saturating_mul(4);
        for (k, v) in self.ordered_by_reading.range(reading_prefix.to_owned()..) {
            if !k.starts_with(reading_prefix) {
                break;
            }
            for m in v {
                out.push(m.clone());
                if out.len() >= cap {
                    break;
                }
            }
            if out.len() >= cap {
                break;
            }
        }
        out.sort_by(rank_order);
        out.truncate(max_results);
        out
    }

    pub fn lookup_next(&self, prev_surface: &str, max_results: usize) -> Vec<JaNextMatch> {
        let mut out = Vec::new();
        if prev_surface.is_empty() || max_results == 0 {
            return out;
        }
        let Some(mp) = self.bigrams.get(prev_surface) else {
            return out;
        };
        out.reserve(mp.len());
        for (next, val) in mp {
            out.push(JaNextMatch {
                surface: next.clone(),
                commits: val.commits,
                last_time: val.last_time,
            });
        }
        out.sort_by(|a, b| {
            b.last_time
                .cmp(&a.last_time)
                .then_with(|| b.commits.cmp(&a.commits))
                .then_with(|| a.surface.cmp(&b.surface))
        });
        out.truncate(max_results);
        out
    }

    pub fn is_suppressed(&self, reading: &str, surface: &str) -> bool {
        self.suppressed
            .contains(&(reading.to_owned(), surface.to_owned()))
    }
}
