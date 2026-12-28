use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::read::DeflateDecoder;
use sha2::{Digest, Sha256};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[derive(Clone, Debug)]
pub struct SourceSpec {
    pub key: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub filename: &'static str,
    pub license: &'static str,
    pub desc: &'static str,
}

pub fn crc32(data: &[u8]) -> u32 {
    crc32fast::hash(data)
}

pub fn sha256_bytes(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex_lower(&digest)
}

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

pub fn align8(buf: &mut Vec<u8>) {
    let rem = buf.len() % 8;
    if rem != 0 {
        buf.resize(buf.len() + (8 - rem), 0);
    }
}

/// Splits text on `\r\n`, `\n`, or standalone `\r` (matching Python's universal-newline `splitlines()`).
pub fn split_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            lines.push(&text[start..i]);
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            start = i;
        } else if bytes[i] == b'\n' {
            lines.push(&text[start..i]);
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        lines.push(&text[start..]);
    }
    lines
}

pub fn repo_root() -> PathBuf {
    if let Ok(dir) = std::env::current_dir() {
        let mut cur = dir.as_path();
        loop {
            if cur.join("Cargo.toml").is_file() && cur.join("data").is_dir() {
                return cur.to_path_buf();
            }
            match cur.parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    } else if path == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(path)
}

pub fn default_home_cache() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join("scratch/SebType/cache")
    } else {
        PathBuf::from("scratch/SebType/cache")
    }
}

/// Download a pinned upstream source into `cache_dir` using curl capped at 35 MiB/s (<= 300 Mbit/s).
pub fn fetch_source(cache_dir: &Path, spec: &SourceSpec, offline: bool) -> Result<PathBuf, String> {
    let dest = cache_dir.join(spec.filename);
    if dest.is_file() {
        if let Ok(got) = sha256_file(&dest) {
            if got == spec.sha256 {
                return Ok(dest);
            }
        }
    }
    if offline {
        return Err(format!(
            "Offline mode: cached source missing or hash mismatch: {}",
            dest.display()
        ));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("create_dir_all({}): {e}", parent.display()))?;
    }
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut part_os = dest.as_os_str().to_os_string();
    part_os.push(format!(".part.{}.{seq}", std::process::id()));
    let part = PathBuf::from(part_os);
    let mut guard = TempFileGuard::new(part.clone());

    eprintln!("Downloading {} ({})...", spec.key, spec.desc);
    // Capped at 35 MiB/s (<= 300 Mbit/s, tools/check-downloads.py).
    let status = Command::new("curl")
        .args(["--limit-rate", "35M", "-fsSL", "-o"])
        .arg(&part)
        .arg(spec.url)
        .status()
        .map_err(|e| format!("failed to start download for {}: {e}", spec.url))?;
    if !status.success() {
        return Err(format!("download failed ({status}) for {}", spec.url));
    }
    let got = sha256_file(&part).map_err(|e| format!("sha256({}): {e}", part.display()))?;
    if got != spec.sha256 {
        return Err(format!(
            "SHA-256 mismatch for {}: got {}, expected {}",
            spec.url, got, spec.sha256
        ));
    }
    fs::rename(&part, &dest)
        .map_err(|e| format!("rename({} -> {}): {e}", part.display(), dest.display()))?;
    guard.disarm();
    Ok(dest)
}

#[derive(Default)]
pub struct StringPool {
    buf: Vec<u8>,
    off: HashMap<Vec<u8>, u32>,
}

impl StringPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn intern(&mut self, s: &str) -> (u32, usize) {
        let b = s.as_bytes();
        if b.is_empty() {
            return (0, 0);
        }
        if let Some(&o) = self.off.get(b) {
            return (o, b.len());
        }
        let o = self.buf.len() as u32;
        self.buf.extend_from_slice(b);
        self.off.insert(b.to_vec(), o);
        (o, b.len())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

fn read_u16_le(data: &[u8], off: usize) -> Result<u16, String> {
    let end = off
        .checked_add(2)
        .ok_or_else(|| format!("offset overflow reading u16 at {off}"))?;
    let s: [u8; 2] = data
        .get(off..end)
        .ok_or_else(|| format!("unexpected EOF reading u16 at {off}"))?
        .try_into()
        .unwrap();
    Ok(u16::from_le_bytes(s))
}

fn read_u32_le(data: &[u8], off: usize) -> Result<u32, String> {
    let end = off
        .checked_add(4)
        .ok_or_else(|| format!("offset overflow reading u32 at {off}"))?;
    let s: [u8; 4] = data
        .get(off..end)
        .ok_or_else(|| format!("unexpected EOF reading u32 at {off}"))?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(s))
}

/// Minimal std + flate2 ZIP reader supporting Store (0) and Deflate (8) entries.
/// If `target_name` is `None`, reads the first entry in the archive.
pub fn zip_read_entry(data: &[u8], target_name: Option<&str>) -> Result<(String, Vec<u8>), String> {
    if data.len() < 22 {
        return Err("ZIP archive too small".to_string());
    }
    let min_eocd = data.len().saturating_sub(22 + 65535);
    let mut eocd_off = None;
    for pos in (min_eocd..=data.len() - 22).rev() {
        if &data[pos..pos + 4] == b"PK\x05\x06" {
            let comment_len = read_u16_le(data, pos + 20)? as usize;
            if pos.checked_add(22).and_then(|v| v.checked_add(comment_len)) == Some(data.len()) {
                eocd_off = Some(pos);
                break;
            }
        }
    }
    let eocd = eocd_off.ok_or_else(|| "ZIP End of Central Directory not found".to_string())?;
    let entry_count = read_u16_le(data, eocd + 10)? as usize;
    let cd_offset = read_u32_le(data, eocd + 16)? as usize;

    let mut pos = cd_offset;
    for _ in 0..entry_count {
        let sig_end = pos
            .checked_add(4)
            .ok_or_else(|| format!("ZIP central directory offset overflow at {pos}"))?;
        if data.get(pos..sig_end) != Some(b"PK\x01\x02") {
            return Err(format!("invalid ZIP central directory signature at {pos}"));
        }
        let method = read_u16_le(data, pos.checked_add(10).ok_or("ZIP offset overflow")?)?;
        let expected_crc = read_u32_le(data, pos.checked_add(16).ok_or("ZIP offset overflow")?)?;
        let comp_size =
            read_u32_le(data, pos.checked_add(20).ok_or("ZIP offset overflow")?)? as usize;
        let uncomp_size =
            read_u32_le(data, pos.checked_add(24).ok_or("ZIP offset overflow")?)? as usize;
        let name_len =
            read_u16_le(data, pos.checked_add(28).ok_or("ZIP offset overflow")?)? as usize;
        let extra_len =
            read_u16_le(data, pos.checked_add(30).ok_or("ZIP offset overflow")?)? as usize;
        let comment_len =
            read_u16_le(data, pos.checked_add(32).ok_or("ZIP offset overflow")?)? as usize;
        let local_off =
            read_u32_le(data, pos.checked_add(42).ok_or("ZIP offset overflow")?)? as usize;

        let name_start = pos.checked_add(46).ok_or("ZIP entry offset overflow")?;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or("ZIP entry name offset overflow")?;
        let name_bytes = data
            .get(name_start..name_end)
            .ok_or_else(|| "ZIP entry name out of bounds".to_string())?;
        let name = std::str::from_utf8(name_bytes)
            .map_err(|e| format!("ZIP entry name invalid UTF-8: {e}"))?
            .to_string();
        pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or("ZIP entry advance overflow")?;

        let matched = match target_name {
            Some(want) => name == want,
            None => true,
        };
        if !matched {
            continue;
        }

        let local_sig_end = local_off
            .checked_add(4)
            .ok_or_else(|| format!("ZIP local header offset overflow at {local_off}"))?;
        if data.get(local_off..local_sig_end) != Some(b"PK\x03\x04") {
            return Err(format!("invalid ZIP local header signature at {local_off}"));
        }
        let local_name_len = read_u16_le(
            data,
            local_off
                .checked_add(26)
                .ok_or("ZIP local offset overflow")?,
        )? as usize;
        let local_extra_len = read_u16_le(
            data,
            local_off
                .checked_add(28)
                .ok_or("ZIP local offset overflow")?,
        )? as usize;
        let data_start = local_off
            .checked_add(30)
            .and_then(|v| v.checked_add(local_name_len))
            .and_then(|v| v.checked_add(local_extra_len))
            .ok_or_else(|| format!("ZIP data offset overflow for {name}"))?;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| format!("ZIP compressed data size overflow for {name}"))?;
        let comp_slice = data
            .get(data_start..data_end)
            .ok_or_else(|| format!("ZIP compressed data out of bounds for {name}"))?;

        let out = match method {
            0 => comp_slice.to_vec(),
            8 => {
                let dec = DeflateDecoder::new(comp_slice);
                let cap = uncomp_size
                    .min(comp_slice.len().saturating_mul(4))
                    .min(16 * 1024 * 1024);
                let mut buf = Vec::with_capacity(cap);
                let limit = (uncomp_size as u64).saturating_add(1);
                dec.take(limit)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("ZIP deflate error for {name}: {e}"))?;
                buf
            }
            other => {
                return Err(format!(
                    "unsupported ZIP compression method {other} for {name}"
                ))
            }
        };
        if out.len() != uncomp_size {
            return Err(format!(
                "ZIP uncompressed size mismatch for {name}: got {}, expected {uncomp_size}",
                out.len()
            ));
        }
        let actual_crc = crc32(&out);
        if actual_crc != expected_crc {
            return Err(format!(
                "ZIP CRC-32 mismatch for {name}: got {actual_crc:#x}, expected {expected_crc:#x}"
            ));
        }
        return Ok((name, out));
    }

    Err(format!("ZIP entry not found: {:?}", target_name))
}

pub fn zip_read_file(path: &Path, target_name: Option<&str>) -> Result<(String, Vec<u8>), String> {
    let bytes = fs::read(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    zip_read_entry(&bytes, target_name)
}

/// Minimal POSIX/ustar tar reader (extracts a single named member from uncompressed tar bytes).
pub fn tar_extract_member(tar_bytes: &[u8], target: &str) -> Result<Vec<u8>, String> {
    let mut pos = 0usize;
    let mut pending_long_name: Option<String> = None;

    while pos + 512 <= tar_bytes.len() {
        let hdr = &tar_bytes[pos..pos + 512];
        pos += 512;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        let raw_name = cstr_utf8(&hdr[0..100]);
        let prefix = cstr_utf8(&hdr[345..500]);
        let typeflag = hdr[156];
        let size = parse_tar_size(&hdr[124..136])?;

        let full_name = if let Some(ln) = pending_long_name.take() {
            ln
        } else if !prefix.is_empty() {
            format!("{prefix}/{raw_name}")
        } else {
            raw_name
        };

        let end = pos
            .checked_add(size)
            .ok_or_else(|| "tar member size overflow".to_string())?;
        if end > tar_bytes.len() {
            return Err(format!("tar member {full_name} truncated"));
        }
        let payload = &tar_bytes[pos..end];
        let padded = (size + 511) & !511;
        pos += padded;

        if typeflag == b'L' {
            let trimmed = payload
                .iter()
                .position(|&b| b == 0)
                .map(|i| &payload[..i])
                .unwrap_or(payload);
            pending_long_name = Some(String::from_utf8_lossy(trimmed).into_owned());
            continue;
        }

        let norm = full_name.strip_prefix("./").unwrap_or(&full_name);
        if norm == target {
            return Ok(payload.to_vec());
        }
    }
    Err(format!("{target} missing in tar archive"))
}

fn cstr_utf8(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_tar_size(field: &[u8]) -> Result<usize, String> {
    if !field.is_empty() && (field[0] & 0x80) != 0 {
        let mut val = (field[0] & 0x7F) as u64;
        for &b in &field[1..] {
            val = (val << 8) | (b as u64);
        }
        return Ok(val as usize);
    }
    let s = cstr_utf8(field);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    usize::from_str_radix(trimmed, 8)
        .map_err(|e| format!("invalid tar octal size {trimmed:?}: {e}"))
}

pub fn extract_zst_tar_member(tar_zst_path: &Path, target: &str) -> Result<Vec<u8>, String> {
    if let Ok(output) = Command::new("zstd").arg("-dc").arg(tar_zst_path).output() {
        if output.status.success() {
            return tar_extract_member(&output.stdout, target);
        }
    }
    let output = Command::new("tar")
        .args(["--zstd", "-xOf"])
        .arg(tar_zst_path)
        .arg(target)
        .output()
        .map_err(|e| format!("failed to extract {target} via zstd/tar: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "tar --zstd failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(output.stdout)
}

/// Single-char codepoint map plus multi-char phrase map loaded from an OpenCC dictionary.
pub type OpenCcTable = (BTreeMap<u32, u32>, BTreeMap<String, String>);

/// Loads an OpenCC dictionary file into (single-char cp->cp map, multi-char phrase map).
pub fn load_opencc_table(path: &Path) -> Result<OpenCcTable, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read({}): {e}", path.display()))?;
    Ok(parse_opencc_table(&text))
}

pub fn parse_opencc_table(text: &str) -> OpenCcTable {
    let mut chars = BTreeMap::new();
    let mut phrases = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((src, dsts)) = line.split_once('\t') else {
            continue;
        };
        let dst = dsts.split(' ').next().unwrap_or("").trim();
        if src.is_empty() || dst.is_empty() {
            continue;
        }
        let mut sc = src.chars();
        let mut dc = dst.chars();
        if let (Some(s0), None, Some(d0), None) = (sc.next(), sc.next(), dc.next(), dc.next()) {
            if s0 != d0 {
                chars.insert(s0 as u32, d0 as u32);
            }
        } else {
            phrases.insert(src.to_string(), dst.to_string());
        }
    }
    (chars, phrases)
}

/// Packs OpenCC conversion tables identically to `wb86.dict` (`dedup_pool = true`)
/// or `zh.dict` (`dedup_pool = false`).
pub fn pack_conv_section(
    s2t_chars: &[(u32, u32)],
    t2s_chars: &[(u32, u32)],
    s2t_phrases: &[(String, String)],
    t2s_phrases: &[(String, String)],
    dedup_pool: bool,
) -> Vec<u8> {
    let mut s2t_c: Vec<(u32, u32)> = s2t_chars.to_vec();
    s2t_c.sort_unstable();
    s2t_c.dedup();

    let mut t2s_c: Vec<(u32, u32)> = t2s_chars.to_vec();
    t2s_c.sort_unstable();
    t2s_c.dedup();

    let mut s2t_p_map: BTreeMap<&str, &str> = BTreeMap::new();
    for (k, v) in s2t_phrases {
        s2t_p_map.insert(k.as_str(), v.as_str());
    }
    let mut t2s_p_map: BTreeMap<&str, &str> = BTreeMap::new();
    for (k, v) in t2s_phrases {
        t2s_p_map.insert(k.as_str(), v.as_str());
    }

    let mut pool = Vec::new();
    let mut pool_map: HashMap<Vec<u8>, u32> = HashMap::new();
    let mut intern = |s: &str| -> (u32, usize) {
        let b = s.as_bytes();
        if dedup_pool {
            if let Some(&off) = pool_map.get(b) {
                return (off, b.len());
            }
            let off = pool.len() as u32;
            pool.extend_from_slice(b);
            pool_map.insert(b.to_vec(), off);
            (off, b.len())
        } else {
            let off = pool.len() as u32;
            pool.extend_from_slice(b);
            (off, b.len())
        }
    };

    let mut s2t_p_recs = Vec::with_capacity(s2t_p_map.len());
    let mut s2t_max = 0u32;
    for (k, v) in s2t_p_map {
        let (ko, kl) = intern(k);
        let (vo, vl) = intern(v);
        if kl <= 65535 && vl <= 65535 {
            s2t_max = s2t_max.max(kl as u32);
            s2t_p_recs.push((ko, vo, kl as u16, vl as u16));
        }
    }

    let mut t2s_p_recs = Vec::with_capacity(t2s_p_map.len());
    let mut t2s_max = 0u32;
    for (k, v) in t2s_p_map {
        let (ko, kl) = intern(k);
        let (vo, vl) = intern(v);
        if kl <= 65535 && vl <= 65535 {
            t2s_max = t2s_max.max(kl as u32);
            t2s_p_recs.push((ko, vo, kl as u16, vl as u16));
        }
    }

    let mut sec = Vec::new();
    for v in [
        s2t_c.len() as u32,
        s2t_p_recs.len() as u32,
        t2s_c.len() as u32,
        t2s_p_recs.len() as u32,
        s2t_max,
        t2s_max,
        pool.len() as u32,
        0u32,
    ] {
        sec.extend_from_slice(&v.to_le_bytes());
    }
    for (src, dst) in s2t_c {
        sec.extend_from_slice(&src.to_le_bytes());
        sec.extend_from_slice(&dst.to_le_bytes());
    }
    for (src, dst) in t2s_c {
        sec.extend_from_slice(&src.to_le_bytes());
        sec.extend_from_slice(&dst.to_le_bytes());
    }
    for (ko, vo, kl, vl) in s2t_p_recs {
        sec.extend_from_slice(&ko.to_le_bytes());
        sec.extend_from_slice(&vo.to_le_bytes());
        sec.extend_from_slice(&kl.to_le_bytes());
        sec.extend_from_slice(&vl.to_le_bytes());
    }
    for (ko, vo, kl, vl) in t2s_p_recs {
        sec.extend_from_slice(&ko.to_le_bytes());
        sec.extend_from_slice(&vo.to_le_bytes());
        sec.extend_from_slice(&kl.to_le_bytes());
        sec.extend_from_slice(&vl.to_le_bytes());
    }
    sec.extend_from_slice(&pool);
    sec
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn zip_read_entry_rejects_oversized_deflate_payload() {
        let payload = vec![b'a'; 1024];
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&payload).unwrap();
        let comp = enc.finish().unwrap();
        let crc = crc32(&payload);
        let name = b"bomb.txt";
        // Claim uncompressed size is only 16 bytes even though deflate expands to 1024 bytes.
        let fake_uncomp = 16u32;

        let mut zip = Vec::new();
        // Local file header
        zip.extend_from_slice(b"PK\x03\x04");
        zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
        zip.extend_from_slice(&0u16.to_le_bytes()); // flags
        zip.extend_from_slice(&8u16.to_le_bytes()); // deflate
        zip.extend_from_slice(&0u32.to_le_bytes()); // mod time/date
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        zip.extend_from_slice(&fake_uncomp.to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes()); // extra len
        zip.extend_from_slice(name);
        zip.extend_from_slice(&comp);

        let cd_off = zip.len() as u32;
        // Central directory header
        zip.extend_from_slice(b"PK\x01\x02");
        zip.extend_from_slice(&20u16.to_le_bytes()); // version made by
        zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
        zip.extend_from_slice(&0u16.to_le_bytes()); // flags
        zip.extend_from_slice(&8u16.to_le_bytes()); // deflate
        zip.extend_from_slice(&0u32.to_le_bytes()); // mod time/date
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        zip.extend_from_slice(&fake_uncomp.to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes()); // extra len
        zip.extend_from_slice(&0u16.to_le_bytes()); // comment len
        zip.extend_from_slice(&0u16.to_le_bytes()); // disk number
        zip.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        zip.extend_from_slice(&0u32.to_le_bytes()); // external attr
        zip.extend_from_slice(&0u32.to_le_bytes()); // local header offset
        zip.extend_from_slice(name);

        let cd_size = (zip.len() as u32) - cd_off;
        // End of central directory
        zip.extend_from_slice(b"PK\x05\x06");
        zip.extend_from_slice(&0u16.to_le_bytes()); // disk
        zip.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        zip.extend_from_slice(&1u16.to_le_bytes()); // entries on disk
        zip.extend_from_slice(&1u16.to_le_bytes()); // total entries
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_off.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes()); // comment len

        let err = zip_read_entry(&zip, Some("bomb.txt")).unwrap_err();
        assert!(err.contains("size mismatch"), "unexpected error: {err}");
    }
}
