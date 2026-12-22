// SebType on Windows: one-time migration of legacy Rime user data (%APPDATA%\Rime) into
// SebType's own PinyinStore folder (%APPDATA%\SebType\chinese) and sebtype.conf. Pure Rust std,
// zero external dependencies (reads Rime text snapshots, custom_phrase.txt, rime_ice.custom.yaml,
// and uncompressed LevelDB *.userdb). Fail-closed: zh_migrated.stamp is written only when every
// present source file is read/parsed cleanly and every destination write succeeds.
// Portable Rust port of windows/src/rime_migrate.h. Apache-2.0, SebType.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const LEVELDB_TABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;

const LEARNED_HEADER: &str = "# SebType zh_learned 1\n";
const MY_WORDS_MARKER: &str = "# SebType: My words";
const EARLIEST_TIME: i64 = 1_577_836_800; // 2020-01-01 (matches PinyinStore)
const LEVELDB_FOOTER_SIZE: usize = 48;
const LEVELDB_WAL_BLOCK_SIZE: usize = 32_768;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MigrateResult {
    pub ran: bool,
    pub ok: bool,
    pub learned_count: usize,
    pub tombstone_count: usize,
    pub my_words_count: usize,
    pub synced_devices_count: usize,
    pub migrated_page_size: i32,
}

enum ReadStatus {
    Ok(Vec<u8>),
    Missing,
    Error,
}

fn read_file_checked(path: &Path) -> ReadStatus {
    match fs::read(path) {
        Ok(bytes) => ReadStatus::Ok(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => ReadStatus::Missing,
        Err(_) => ReadStatus::Error,
    }
}

fn read_file_string_checked(path: &Path) -> Option<Option<String>> {
    match read_file_checked(path) {
        ReadStatus::Ok(bytes) => Some(Some(String::from_utf8_lossy(&bytes).into_owned())),
        ReadStatus::Missing => Some(None),
        ReadStatus::Error => None,
    }
}

fn atomic_write(dst: &Path, data: &[u8]) -> bool {
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() && fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);

    let write_ok = (|| -> io::Result<()> {
        let mut f = File::create(&tmp)?;
        if !data.is_empty() {
            f.write_all(data)?;
        }
        f.flush()?;
        f.sync_all()?;
        Ok(())
    })()
    .is_ok();
    if !write_ok {
        let _ = fs::remove_file(&tmp);
        return false;
    }

    #[cfg(windows)]
    let moved = crate::win32::move_file_replace_write_through(&tmp, dst);
    #[cfg(not(windows))]
    let moved = fs::rename(&tmp, dst).is_ok();

    if !moved {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    true
}

fn trim_ascii(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

fn has_control(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'\t' | b'\n' | b'\r' | b'\0'))
}

fn parse_i64_strict(s: &str) -> Option<i64> {
    if s.is_empty() || s.starts_with('+') {
        return None;
    }
    s.parse::<i64>().ok()
}

fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

fn read_u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn read_u64_le(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn decode_varint32(data: &[u8], pos: &mut usize) -> Option<u32> {
    let mut result = 0u32;
    let mut shift = 0u32;
    while shift <= 28 && *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        result |= ((b & 0x7f) as u32) << shift;
        if (b & 0x80) == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

fn decode_varint64(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while shift <= 63 && *pos < data.len() {
        let b = data[*pos];
        *pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len()
        && s.as_bytes()[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

// Exact same tick->timestamp conversion as UserStore::parse_rime_userdb_txt so migrated local
// tombstones compare accurately against copied remote sync/*/rime_ice.userdb.txt entries.
fn normalize_rime_time(tick: i64) -> i64 {
    if tick >= EARLIEST_TIME {
        tick
    } else {
        EARLIEST_TIME + tick.max(1)
    }
}

#[derive(Clone, Debug)]
struct LearnedRow {
    code: String,
    text: String,
    commits: i32,
    last_time: i64,
    deleted: bool,
}

#[derive(Clone, Copy, Debug)]
struct RimeRawEntry {
    commits: i32,
    tick: i64,
    deleted: bool,
}

fn parse_rime_value(meta: &str) -> Option<(i32, i64, bool)> {
    let mut c = 0i64;
    let mut t = 0i64;
    let mut saw_c = false;
    let bytes = meta.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\r' | b'\t') {
            pos += 1;
        }
        let end = bytes[pos..]
            .iter()
            .position(|&b| b == b' ')
            .map(|rel| pos + rel)
            .unwrap_or(bytes.len());
        let kv = meta[pos..end].trim_end_matches(|ch| matches!(ch, '\r' | '\t'));
        if let Some(rest) = kv.strip_prefix("c=") {
            if let Some(v) = parse_i64_strict(rest) {
                c = v;
                saw_c = true;
            }
        } else if let Some(rest) = kv.strip_prefix("t=") {
            if let Some(v) = parse_i64_strict(rest) {
                t = v;
            }
        }
        pos = end;
    }
    if !saw_c {
        return None;
    }
    let deleted = c <= 0;
    let commits = if deleted {
        0
    } else {
        c.clamp(1, i32::MAX as i64) as i32
    };
    Some((commits, t, deleted))
}

fn merge_rime_entry(
    dst: &mut BTreeMap<(String, String), RimeRawEntry>,
    code: String,
    text: String,
    commits: i32,
    tick: i64,
    deleted: bool,
) {
    if code.is_empty() || text.is_empty() || has_control(&code) || has_control(&text) {
        return;
    }
    let key = (code, text);
    match dst.get_mut(&key) {
        None => {
            dst.insert(
                key,
                RimeRawEntry {
                    commits,
                    tick,
                    deleted,
                },
            );
        }
        Some(existing) => {
            if tick > existing.tick {
                *existing = RimeRawEntry {
                    commits,
                    tick,
                    deleted,
                };
            } else if tick == existing.tick {
                if deleted || existing.deleted {
                    *existing = RimeRawEntry {
                        commits: 0,
                        tick,
                        deleted: true,
                    };
                } else {
                    existing.commits = existing.commits.max(commits);
                }
            }
        }
    }
}

fn parse_rime_snapshot_text(
    content: &str,
    out: &mut BTreeMap<(String, String), RimeRawEntry>,
) {
    let content = strip_bom(content);
    for raw_line in content.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() || line.starts_with('#') || line.starts_with('\x01') {
            continue;
        }
        let Some(t1) = line.find('\t') else {
            continue;
        };
        let Some(rel_t2) = line[t1 + 1..].find('\t') else {
            continue;
        };
        let t2 = t1 + 1 + rel_t2;
        let code = trim_ascii(&line[..t1]).to_owned();
        let text = line[t1 + 1..t2].to_owned();
        if let Some((c, t, del)) = parse_rime_value(&line[t2 + 1..]) {
            merge_rime_entry(out, code, text, c, t, del);
        }
    }
}

fn is_rime_snapshot_content(content: &str) -> bool {
    let content = strip_bom(content);
    let first = content
        .split('\n')
        .next()
        .unwrap_or("")
        .strip_suffix('\r')
        .unwrap_or_else(|| content.split('\n').next().unwrap_or(""));
    first == "# Rime user dictionary"
}

struct LevelRec {
    seq: u64,
    deleted: bool,
    value: Vec<u8>,
}

fn record_level_op(
    recs: &mut BTreeMap<Vec<u8>, LevelRec>,
    key: Vec<u8>,
    seq: u64,
    deleted: bool,
    value: Vec<u8>,
) {
    let replace = match recs.get(&key) {
        None => true,
        Some(existing) => seq >= existing.seq,
    };
    if replace {
        recs.insert(
            key,
            LevelRec {
                seq,
                deleted,
                value,
            },
        );
    }
}

fn parse_level_block<F>(block: &[u8], mut emit: F) -> bool
where
    F: FnMut(&[u8], &[u8]) -> bool,
{
    if block.len() < 4 {
        return false;
    }
    let num_restarts = read_u32_le(&block[block.len() - 4..]) as usize;
    if num_restarts == 0 || num_restarts > (block.len() - 4) / 4 {
        return false;
    }
    let limit = block.len() - (num_restarts + 1) * 4;
    let mut pos = 0usize;
    let mut key: Vec<u8> = Vec::new();
    while pos < limit {
        let Some(shared) = decode_varint32(block, &mut pos) else {
            return false;
        };
        let Some(non_shared) = decode_varint32(block, &mut pos) else {
            return false;
        };
        let Some(val_len) = decode_varint32(block, &mut pos) else {
            return false;
        };
        let shared = shared as usize;
        let non_shared = non_shared as usize;
        let val_len = val_len as usize;
        if shared > key.len() || non_shared > limit.saturating_sub(pos) {
            return false;
        }
        key.truncate(shared);
        key.extend_from_slice(&block[pos..pos + non_shared]);
        pos += non_shared;
        if val_len > limit.saturating_sub(pos) {
            return false;
        }
        let val = &block[pos..pos + val_len];
        pos += val_len;
        if !emit(&key, val) {
            return false;
        }
    }
    pos == limit
}

fn read_level_sst(path: &Path, recs: &mut BTreeMap<Vec<u8>, LevelRec>) -> bool {
    let ReadStatus::Ok(buf) = read_file_checked(path) else {
        return false;
    };
    if buf.len() < LEVELDB_FOOTER_SIZE {
        return false;
    }
    let sz = buf.len();
    let footer = &buf[sz - LEVELDB_FOOTER_SIZE..];
    if read_u64_le(&footer[40..48]) != LEVELDB_TABLE_MAGIC {
        return false;
    }

    let mut fp = 0usize;
    let fslice = &footer[..40];
    let Some(_meta_off) = decode_varint64(fslice, &mut fp) else {
        return false;
    };
    let Some(_meta_sz) = decode_varint64(fslice, &mut fp) else {
        return false;
    };
    let Some(idx_off) = decode_varint64(fslice, &mut fp) else {
        return false;
    };
    let Some(idx_sz) = decode_varint64(fslice, &mut fp) else {
        return false;
    };

    let (Ok(idx_off), Ok(idx_sz)) = (usize::try_from(idx_off), usize::try_from(idx_sz)) else {
        return false;
    };
    if idx_off > sz || idx_sz > sz - idx_off || sz - idx_off - idx_sz < 5 {
        return false;
    }
    // Byte after block is compression type: 0 = kNoCompression (fail closed on compressed blocks).
    if buf[idx_off + idx_sz] != 0 {
        return false;
    }

    let mut data_blocks = Vec::new();
    let index_ok = parse_level_block(&buf[idx_off..idx_off + idx_sz], |_, handle| {
        let mut hp = 0usize;
        let Some(off) = decode_varint64(handle, &mut hp) else {
            return false;
        };
        let Some(len) = decode_varint64(handle, &mut hp) else {
            return false;
        };
        data_blocks.push((off, len));
        true
    });
    if !index_ok {
        return false;
    }

    for (off, len) in data_blocks {
        let (Ok(off), Ok(len)) = (usize::try_from(off), usize::try_from(len)) else {
            return false;
        };
        if off > sz || len > sz - off || sz - off - len < 5 {
            return false;
        }
        if buf[off + len] != 0 {
            return false;
        }
        let block_ok = parse_level_block(&buf[off..off + len], |ikey, val| {
            if ikey.len() < 8 {
                return false;
            }
            let tag = read_u64_le(&ikey[ikey.len() - 8..]);
            let kind = (tag & 0xff) as u8;
            let seq = tag >> 8;
            if kind != 0 && kind != 1 {
                return false;
            }
            record_level_op(
                recs,
                ikey[..ikey.len() - 8].to_vec(),
                seq,
                kind == 0,
                val.to_vec(),
            );
            true
        });
        if !block_ok {
            return false;
        }
    }
    true
}

fn parse_write_batch(batch: &[u8], recs: &mut BTreeMap<Vec<u8>, LevelRec>) -> bool {
    if batch.len() < 12 {
        return false;
    }
    let seq = read_u64_le(&batch[0..8]);
    let count = read_u32_le(&batch[8..12]);
    let mut pos = 12usize;
    for i in 0..count {
        if pos >= batch.len() {
            return false;
        }
        let tag = batch[pos];
        pos += 1;
        let Some(klen) = decode_varint32(batch, &mut pos) else {
            return false;
        };
        let klen = klen as usize;
        if klen > batch.len() - pos {
            return false;
        }
        let key = batch[pos..pos + klen].to_vec();
        pos += klen;
        if tag == 1 {
            let Some(vlen) = decode_varint32(batch, &mut pos) else {
                return false;
            };
            let vlen = vlen as usize;
            if vlen > batch.len() - pos {
                return false;
            }
            let val = batch[pos..pos + vlen].to_vec();
            pos += vlen;
            record_level_op(recs, key, seq + i as u64, false, val);
        } else if tag == 0 {
            record_level_op(recs, key, seq + i as u64, true, Vec::new());
        } else {
            return false;
        }
    }
    pos == batch.len()
}

fn read_level_wal(path: &Path, recs: &mut BTreeMap<Vec<u8>, LevelRec>) -> bool {
    let ReadStatus::Ok(buf) = read_file_checked(path) else {
        return false;
    };
    let sz = buf.len();
    let mut assembled = Vec::new();
    let mut in_frag = false;
    let mut block_off = 0usize;
    while block_off < sz {
        let block_end = sz.min(block_off + LEVELDB_WAL_BLOCK_SIZE);
        let mut pos = block_off;
        while pos < block_end {
            if block_end - pos < 7 {
                if buf[pos..block_end].iter().any(|&b| b != 0) {
                    return false;
                }
                break;
            }
            let len = (buf[pos + 4] as usize) | ((buf[pos + 5] as usize) << 8);
            let kind = buf[pos + 6];
            pos += 7;
            if kind == 0 && len == 0 {
                break; // zero-padded tail of block
            }
            if len > block_end - pos {
                return false;
            }
            let frag = &buf[pos..pos + len];
            pos += len;
            match kind {
                1 => {
                    // FULL
                    if in_frag || !parse_write_batch(frag, recs) {
                        return false;
                    }
                }
                2 => {
                    // FIRST
                    if in_frag {
                        return false;
                    }
                    assembled.clear();
                    assembled.extend_from_slice(frag);
                    in_frag = true;
                }
                3 => {
                    // MIDDLE
                    if !in_frag {
                        return false;
                    }
                    assembled.extend_from_slice(frag);
                }
                4 => {
                    // LAST
                    if !in_frag {
                        return false;
                    }
                    assembled.extend_from_slice(frag);
                    if !parse_write_batch(&assembled, recs) {
                        return false;
                    }
                    assembled.clear();
                    in_frag = false;
                }
                _ => return false,
            }
        }
        block_off += LEVELDB_WAL_BLOCK_SIZE;
    }
    !in_frag
}

fn read_level_db_dir(
    dir: &Path,
    out: &mut BTreeMap<(String, String), RimeRawEntry>,
) -> bool {
    let mut recs = BTreeMap::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut ok = true;
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let Ok(ft) = entry.file_type() else {
            return false;
        };
        if !ft.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if ends_with_ignore_ascii_case(&name, ".ldb") || ends_with_ignore_ascii_case(&name, ".sst")
        {
            if !read_level_sst(&entry.path(), &mut recs) {
                ok = false;
            }
        } else if ends_with_ignore_ascii_case(&name, ".log") {
            if !read_level_wal(&entry.path(), &mut recs) {
                ok = false;
            }
        }
    }
    for (key_bytes, rec) in recs {
        if rec.deleted || key_bytes.is_empty() || key_bytes[0] == 0x01 {
            continue;
        }
        let key = String::from_utf8_lossy(&key_bytes);
        let Some(tab) = key.find('\t') else {
            continue;
        };
        let code = trim_ascii(&key[..tab]).to_owned();
        let text = key[tab + 1..].to_owned();
        let val = String::from_utf8_lossy(&rec.value);
        if let Some((c, t, del)) = parse_rime_value(&val) {
            merge_rime_entry(out, code, text, c, t, del);
        }
    }
    ok
}

struct InstallationInfo {
    id: String,
    sync_dir: PathBuf,
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let s = trim_ascii(raw);
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    match next {
                        '\\' => out.push('\\'),
                        '"' => out.push('"'),
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        other => out.push(other),
                    }
                }
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\'' && chars.peek() == Some(&'\'') {
                chars.next();
                out.push('\'');
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    if let Some(hash) = s.find(" #") {
        trim_ascii(&s[..hash]).to_owned()
    } else {
        s.to_owned()
    }
}

fn parse_installation_yaml(rime_dir: &Path) -> Option<InstallationInfo> {
    let mut info = InstallationInfo {
        id: String::new(),
        sync_dir: rime_dir.join("sync"),
    };
    let Some(opt_content) = read_file_string_checked(&rime_dir.join("installation.yaml")) else {
        return None;
    };
    let Some(content) = opt_content else {
        return Some(info);
    };
    for raw_line in strip_bom(&content).lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty()
            || line.starts_with(' ')
            || line.starts_with('\t')
            || line.starts_with('#')
        {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = trim_ascii(k);
        let val = unquote_yaml_scalar(v);
        if key == "installation_id" && !val.is_empty() {
            info.id = val;
        } else if key == "sync_dir" && !val.is_empty() {
            let p = PathBuf::from(&val);
            if p.is_absolute() {
                info.sync_dir = p;
            }
        }
    }
    Some(info)
}

fn parse_rime_page_size(yaml: &str) -> Option<i32> {
    for raw_line in strip_bom(yaml).lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let t = trim_ascii(line);
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some(rest) = t.strip_prefix("menu/page_size:") else {
            continue;
        };
        let val = unquote_yaml_scalar(rest);
        if let Some(n) = parse_i64_strict(&val) {
            if (1..=128).contains(&n) {
                return Some(n as i32);
            }
        }
    }
    None
}

fn conf_has_page_size(ini: &str) -> bool {
    let mut section = String::new();
    for raw_line in strip_bom(ini).lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let t = trim_ascii(line);
        if t.len() > 1 && t.starts_with('[') && t.ends_with(']') {
            section.clear();
            section.push_str(&t[1..t.len() - 1]);
            continue;
        }
        if section != "Candidates" {
            continue;
        }
        if let Some((k, _)) = line.split_once('=') {
            if trim_ascii(k) == "PageSize" {
                return true;
            }
        }
    }
    false
}

fn insert_conf_page_size(ini: &str, page_size: i32) -> String {
    let text = strip_bom(ini);
    let entry = format!("PageSize={page_size}");
    let mut lines: Vec<String> = text
        .lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
        .collect();
    let mut in_candidates = false;
    let mut insert_at = lines.len();
    let mut found_candidates = false;
    for (i, line) in lines.iter().enumerate() {
        let t = trim_ascii(line);
        if t.len() > 1 && t.starts_with('[') && t.ends_with(']') {
            if in_candidates {
                insert_at = i;
                break;
            }
            if t == "[Candidates]" {
                in_candidates = true;
                found_candidates = true;
            }
        }
    }
    if found_candidates {
        lines.insert(insert_at, entry);
    } else {
        lines.push("[Candidates]".to_owned());
        lines.push(entry);
    }
    let mut out = String::new();
    for l in lines {
        out.push_str(&l);
        out.push('\n');
    }
    out
}

fn parse_existing_learned_tsv(content: &str) -> Vec<LearnedRow> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < content.len() {
        let Some(rel_nl) = content[pos..].find('\n') else {
            break;
        };
        let nl = pos + rel_nl;
        let line = content[pos..nl].strip_suffix('\r').unwrap_or(&content[pos..nl]);
        pos = nl + 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(5, '\t');
        let (Some(p0), Some(p1), Some(p2), Some(p3), Some(p4)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let code = trim_ascii(p0).to_owned();
        let text = p1.to_owned();
        if code.is_empty() || text.is_empty() {
            continue;
        }
        let (Some(commits), Some(last_time), Some(del)) = (
            parse_i64_strict(p2),
            parse_i64_strict(p3),
            parse_i64_strict(p4),
        ) else {
            continue;
        };
        out.push(LearnedRow {
            code,
            text,
            commits: commits.clamp(0, i32::MAX as i64) as i32,
            last_time,
            deleted: del != 0,
        });
    }
    out
}

fn format_learned_tsv(rows: &BTreeMap<(String, String), LearnedRow>) -> String {
    let mut out = String::with_capacity(LEARNED_HEADER.len() + rows.len() * 48);
    out.push_str(LEARNED_HEADER);
    for r in rows.values() {
        out.push_str(&r.code);
        out.push('\t');
        out.push_str(&r.text);
        out.push('\t');
        out.push_str(&r.commits.to_string());
        out.push('\t');
        out.push_str(&r.last_time.to_string());
        out.push('\t');
        out.push(if r.deleted { '1' } else { '0' });
        out.push('\n');
    }
    out
}

struct MyWordLine {
    word: String,
    code: String,
    weight: String,
}

fn parse_custom_phrases(raw: &str) -> Vec<MyWordLine> {
    let lines: Vec<&str> = strip_bom(raw)
        .lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut start_idx = 0usize;
    let mut found_marker = false;
    let mut looks_stock_rime_ice = false;
    for (i, &l) in lines.iter().enumerate() {
        if l == MY_WORDS_MARKER {
            found_marker = true;
            start_idx = i + 1;
            break;
        }
        if l.contains("rime-ice") || l.contains("iDvel") {
            looks_stock_rime_ice = true;
        }
    }
    if !found_marker && looks_stock_rime_ice {
        return Vec::new();
    }

    let mut out = Vec::new();
    for &l in &lines[start_idx..] {
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let Some(t1) = l.find('\t') else {
            continue;
        };
        let rest = &l[t1 + 1..];
        let (code_raw, weight_raw) = match rest.find('\t') {
            Some(t2) => (&rest[..t2], Some(&rest[t2 + 1..])),
            None => (rest, None),
        };
        let word = trim_ascii(&l[..t1]).to_owned();
        let code = trim_ascii(code_raw).to_owned();
        if word.is_empty() || code.is_empty() || has_control(&word) || has_control(&code) {
            continue;
        }
        let weight = weight_raw
            .and_then(|w| parse_i64_strict(trim_ascii(w)))
            .map(|n| n.to_string())
            .unwrap_or_default();
        out.push(MyWordLine { word, code, weight });
    }
    out
}

/// Migrates legacy Rime user data (`rime_dir`, e.g. `%APPDATA%\Rime`) into SebType's PinyinStore
/// directory (`dest_dir`, e.g. `%APPDATA%\SebType\chinese`) and optionally `sebtype.conf`
/// (`conf_path`) once, recorded by `dest_dir/zh_migrated.stamp`. Fail-closed: the stamp is only
/// written when every present source file is read/parsed cleanly and every destination write succeeds.
pub fn migrate_from_rime(
    rime_dir: &Path,
    dest_dir: &Path,
    conf_path: Option<&Path>,
    _now_sec: i64,
) -> MigrateResult {
    let mut res = MigrateResult {
        ran: false,
        ok: true,
        ..MigrateResult::default()
    };

    let stamp = dest_dir.join("zh_migrated.stamp");
    let rust_marker = dest_dir.join(".rime-migrated");
    let stamp_exists = match stamp.try_exists() {
        Ok(b) => b,
        Err(_) => {
            res.ran = true;
            res.ok = false;
            return res;
        }
    };
    let rust_marker_exists = match rust_marker.try_exists() {
        Ok(b) => b,
        Err(_) => {
            res.ran = true;
            res.ok = false;
            return res;
        }
    };
    if stamp_exists || rust_marker_exists {
        return res;
    }

    res.ran = true;
    if fs::create_dir_all(dest_dir).is_err() {
        res.ok = false;
        return res;
    }

    let rime_exists = match rime_dir.try_exists() {
        Ok(b) => b,
        Err(_) => {
            res.ok = false;
            return res;
        }
    };
    if !rime_exists {
        res.ok = atomic_write(&stamp, b"migrated=1\nsource=none\n");
        return res;
    }
    let is_dir = match fs::metadata(rime_dir) {
        Ok(m) => m.is_dir(),
        Err(_) => {
            res.ok = false;
            return res;
        }
    };
    if !is_dir {
        res.ok = atomic_write(&stamp, b"migrated=1\nsource=none\n");
        return res;
    }

    let mut all_ok = true;
    let mut pending_my_words: Option<(PathBuf, String, usize)> = None;
    let mut pending_conf: Option<(PathBuf, String, i32)> = None;
    let mut pending_peer_sync: Vec<(PathBuf, Vec<u8>)> = Vec::new();

    // 1. Collect My words (custom_phrase.txt -> zh_my_words.tsv)
    match read_file_string_checked(&rime_dir.join("custom_phrase.txt")) {
        None => all_ok = false,
        Some(None) => {}
        Some(Some(cp_content)) => {
            let migrated = parse_custom_phrases(&cp_content);
            if !migrated.is_empty() {
                let dst_path = dest_dir.join("zh_my_words.tsv");
                match read_file_string_checked(&dst_path) {
                    None => all_ok = false,
                    Some(existing_opt) => {
                        let existing = existing_opt.unwrap_or_default();
                        let mut seen = BTreeSet::new();
                        for raw_line in strip_bom(&existing).lines() {
                            let l = raw_line.strip_suffix('\r').unwrap_or(raw_line);
                            if l.is_empty() || l.starts_with('#') {
                                continue;
                            }
                            let Some(t1) = l.find('\t') else {
                                continue;
                            };
                            let rest = &l[t1 + 1..];
                            let code_raw = match rest.find('\t') {
                                Some(t2) => &rest[..t2],
                                None => rest,
                            };
                            seen.insert((
                                trim_ascii(&l[..t1]).to_owned(),
                                trim_ascii(code_raw).to_owned(),
                            ));
                        }
                        let mut out = existing;
                        if !out.is_empty() && !out.ends_with('\n') {
                            out.push('\n');
                        }
                        let mut added = 0usize;
                        for w in migrated {
                            if !seen.insert((w.word.clone(), w.code.clone())) {
                                continue;
                            }
                            out.push_str(&w.word);
                            out.push('\t');
                            out.push_str(&w.code);
                            if !w.weight.is_empty() {
                                out.push('\t');
                                out.push_str(&w.weight);
                            }
                            out.push('\n');
                            added += 1;
                        }
                        if added > 0 {
                            pending_my_words = Some((dst_path, out, added));
                        }
                    }
                }
            }
        }
    }

    // 2. Collect custom menu/page_size (rime_ice.custom.yaml / default.custom.yaml -> sebtype.conf)
    if let Some(conf) = conf_path {
        if !conf.as_os_str().is_empty() {
            let mut legacy_page_size = None;
            for yaml_name in ["rime_ice.custom.yaml", "default.custom.yaml"] {
                match read_file_string_checked(&rime_dir.join(yaml_name)) {
                    None => all_ok = false,
                    Some(None) => {}
                    Some(Some(y_content)) => {
                        if legacy_page_size.is_none() {
                            legacy_page_size = parse_rime_page_size(&y_content);
                        }
                    }
                }
            }
            if let Some(ps) = legacy_page_size {
                if ps != 6 {
                    match read_file_string_checked(conf) {
                        None => all_ok = false,
                        Some(conf_opt) => {
                            let conf_text = conf_opt.unwrap_or_default();
                            if !conf_has_page_size(&conf_text) {
                                let updated = insert_conf_page_size(&conf_text, ps);
                                pending_conf = Some((conf.to_path_buf(), updated, ps));
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Collect Rime learned words (userdb LevelDB + *.userdb.txt + sync/<dev>/*.userdb.txt)
    let inst = match parse_installation_yaml(rime_dir) {
        Some(i) => i,
        None => {
            all_ok = false;
            InstallationInfo {
                id: String::new(),
                sync_dir: rime_dir.join("sync"),
            }
        }
    };
    let mut rime_entries = BTreeMap::new();

    // 3a. Top-level *.userdb directories (LevelDB) and *.userdb.txt snapshots in rime_dir
    match fs::read_dir(rime_dir) {
        Err(_) => all_ok = false,
        Ok(entries) => {
            for entry in entries {
                let Ok(entry) = entry else {
                    all_ok = false;
                    break;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(meta) = fs::metadata(entry.path()) else {
                    all_ok = false;
                    continue;
                };
                if meta.is_dir() && ends_with_ignore_ascii_case(&name, ".userdb") {
                    if !read_level_db_dir(&entry.path(), &mut rime_entries) {
                        all_ok = false;
                    }
                } else if meta.is_file()
                    && ends_with_ignore_ascii_case(&name, ".userdb.txt")
                    && !name.eq_ignore_ascii_case("zh_my_words.userdb.txt")
                {
                    match read_file_string_checked(&entry.path()) {
                        Some(Some(txt)) => parse_rime_snapshot_text(&txt, &mut rime_entries),
                        _ => all_ok = false,
                    }
                }
            }
        }
    }

    // 3b. Rime sync folder (<sync_dir>/<device>/*.userdb.txt)
    match inst.sync_dir.try_exists() {
        Err(_) => all_ok = false,
        Ok(false) => {}
        Ok(true) => match fs::metadata(&inst.sync_dir) {
            Err(_) => all_ok = false,
            Ok(m) if !m.is_dir() => {}
            Ok(_) => match fs::read_dir(&inst.sync_dir) {
                Err(_) => all_ok = false,
                Ok(dev_entries) => {
                    for dev_entry in dev_entries {
                        let Ok(dev_entry) = dev_entry else {
                            all_ok = false;
                            break;
                        };
                        let Ok(d_meta) = fs::metadata(dev_entry.path()) else {
                            all_ok = false;
                            continue;
                        };
                        if !d_meta.is_dir() {
                            continue;
                        }
                        let dev = dev_entry.file_name().to_string_lossy().into_owned();
                        if dev.is_empty() {
                            continue;
                        }
                        let is_own_device = inst.id.is_empty() || dev.eq_ignore_ascii_case(&inst.id);
                        let Ok(file_entries) = fs::read_dir(dev_entry.path()) else {
                            all_ok = false;
                            continue;
                        };
                        for file_entry in file_entries {
                            let Ok(file_entry) = file_entry else {
                                all_ok = false;
                                break;
                            };
                            let Ok(f_meta) = fs::metadata(file_entry.path()) else {
                                all_ok = false;
                                continue;
                            };
                            if !f_meta.is_file() {
                                continue;
                            }
                            let fname = file_entry.file_name().to_string_lossy().into_owned();
                            if !ends_with_ignore_ascii_case(&fname, ".userdb.txt")
                                || fname.eq_ignore_ascii_case("zh_my_words.userdb.txt")
                            {
                                continue;
                            }
                            let ReadStatus::Ok(raw_bytes) = read_file_checked(&file_entry.path())
                            else {
                                all_ok = false;
                                continue;
                            };
                            let txt = String::from_utf8_lossy(&raw_bytes);
                            if !is_rime_snapshot_content(&txt) {
                                continue;
                            }
                            if is_own_device {
                                parse_rime_snapshot_text(&txt, &mut rime_entries);
                            } else if fname.eq_ignore_ascii_case("rime_ice.userdb.txt") {
                                let dst_sync = dest_dir
                                    .join("sync")
                                    .join(dev_entry.file_name())
                                    .join("rime_ice.userdb.txt");
                                match dst_sync.try_exists() {
                                    Err(_) => all_ok = false,
                                    Ok(true) => {}
                                    Ok(false) => pending_peer_sync.push((dst_sync, raw_bytes)),
                                }
                            } else {
                                // Non-rime_ice schema snapshot from another device: fold into own entries.
                                parse_rime_snapshot_text(&txt, &mut rime_entries);
                            }
                        }
                    }
                }
            },
        },
    }

    // 3c. Fail-closed commit: only write destination files if every source read/parse succeeded
    // so a failed LevelDB read never persists older snapshot entries that would mask newer
    // deletions on retry.
    if all_ok {
        if let Some((dst_path, out, added)) = pending_my_words {
            if atomic_write(&dst_path, out.as_bytes()) {
                res.my_words_count = added;
            } else {
                all_ok = false;
            }
        }
        if let Some((conf, updated, ps)) = pending_conf {
            if atomic_write(&conf, updated.as_bytes()) {
                res.migrated_page_size = ps;
            } else {
                all_ok = false;
            }
        }
        for (dst_sync, raw_bytes) in pending_peer_sync {
            if atomic_write(&dst_sync, &raw_bytes) {
                res.synced_devices_count += 1;
            } else {
                all_ok = false;
            }
        }
        if !rime_entries.is_empty() {
            let mut merged: BTreeMap<(String, String), LearnedRow> = BTreeMap::new();
            let tsv_res = read_file_string_checked(&dest_dir.join("zh_learned.tsv"));
            let wal_res = read_file_string_checked(&dest_dir.join("zh_learned.wal"));
            match &tsv_res {
                None => all_ok = false,
                Some(Some(existing_tsv)) => {
                    for r in parse_existing_learned_tsv(existing_tsv) {
                        let key = (r.code.clone(), r.text.clone());
                        let replace = match merged.get(&key) {
                            None => true,
                            Some(cur) => r.last_time >= cur.last_time,
                        };
                        if replace {
                            merged.insert(key, r);
                        }
                    }
                }
                Some(None) => {}
            }
            match &wal_res {
                None => all_ok = false,
                Some(Some(existing_wal)) => {
                    for r in parse_existing_learned_tsv(existing_wal) {
                        merged.insert((r.code.clone(), r.text.clone()), r);
                    }
                }
                Some(None) => {}
            }
            if tsv_res.is_some() && wal_res.is_some() {
                let mut added_rows = 0usize;
                for (key, raw) in rime_entries {
                    if merged.contains_key(&key) {
                        continue;
                    }
                    let norm_time = normalize_rime_time(raw.tick);
                    if raw.deleted {
                        merged.insert(
                            key.clone(),
                            LearnedRow {
                                code: key.0,
                                text: key.1,
                                commits: 0,
                                last_time: norm_time,
                                deleted: true,
                            },
                        );
                        res.tombstone_count += 1;
                        added_rows += 1;
                    } else if raw.commits > 0 {
                        merged.insert(
                            key.clone(),
                            LearnedRow {
                                code: key.0,
                                text: key.1,
                                commits: raw.commits,
                                last_time: norm_time,
                                deleted: false,
                            },
                        );
                        res.learned_count += 1;
                        added_rows += 1;
                    }
                }
                if added_rows > 0 {
                    let formatted = format_learned_tsv(&merged);
                    if atomic_write(&dest_dir.join("zh_learned.tsv"), formatted.as_bytes()) {
                        let _ = fs::remove_file(dest_dir.join("zh_learned.wal"));
                    } else {
                        all_ok = false;
                    }
                }
            }
        }
    }

    if all_ok {
        let stamp_text = format!(
            "migrated=1\nlearned={}\ntombstones={}\nmy_words={}\nsynced_devices={}\npage_size={}\n",
            res.learned_count,
            res.tombstone_count,
            res.my_words_count,
            res.synced_devices_count,
            res.migrated_page_size,
        );
        all_ok = atomic_write(&stamp, stamp_text.as_bytes());
    }
    res.ok = all_ok;
    res
}
