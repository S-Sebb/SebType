//! Minimal read-only LevelDB reader (SSTable `.ldb`/`.sst` + WAL `.log` + `MANIFEST`, with Snappy
//! decompression) for one-time migration of legacy Rime `rime_ice.userdb` directories into
//! SebType's `PinyinStore` (`zh_learned.tsv`) without linking LevelDB, Snappy, or librime (#564).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

const TABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;
const FOOTER_SIZE: usize = 48;
const BLOCK_TRAILER_SIZE: usize = 5; // 1 byte compression type + 4 bytes masked CRC32
const WAL_BLOCK_SIZE: usize = 32768;
const WAL_HEADER_SIZE: usize = 7; // 4 bytes CRC + 2 bytes length + 1 byte type
const MAX_DECOMPRESSED_BLOCK: usize = 64 * 1024 * 1024;

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Decodes an unsigned LEB128 varint (up to 64 bits), returning `(value, bytes_consumed)`.
fn decode_varint(buf: &[u8]) -> Option<(u64, usize)> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for (i, &b) in buf.iter().enumerate() {
        if shift >= 64 {
            return None;
        }
        val |= u64::from(b & 0x7f) << shift;
        if b < 0x80 {
            return Some((val, i + 1));
        }
        shift += 7;
    }
    None
}

/// Pure-Rust Snappy decompressor (RFC / Google Snappy format).
pub fn snappy_decompress(src: &[u8]) -> io::Result<Vec<u8>> {
    let (uncompressed_len, mut pos) =
        decode_varint(src).ok_or_else(|| err("snappy: truncated length"))?;
    let uncompressed_len =
        usize::try_from(uncompressed_len).map_err(|_| err("snappy: length overflow"))?;
    if uncompressed_len > MAX_DECOMPRESSED_BLOCK {
        return Err(err("snappy: block too large"));
    }
    let mut out = Vec::with_capacity(uncompressed_len);
    while pos < src.len() {
        let tag = src[pos];
        pos += 1;
        match tag & 0x03 {
            0 => {
                // Literal
                let extra = usize::from(tag >> 2);
                let len = if extra < 60 {
                    extra + 1
                } else {
                    let nbytes = extra - 59; // 1..=4
                    let len_end = pos
                        .checked_add(nbytes)
                        .ok_or_else(|| err("snappy: truncated literal length"))?;
                    let len_bytes = src
                        .get(pos..len_end)
                        .ok_or_else(|| err("snappy: truncated literal length"))?;
                    let mut n = 0usize;
                    for (i, &b) in len_bytes.iter().enumerate() {
                        n |= usize::from(b) << (8 * i);
                    }
                    pos = len_end;
                    n.checked_add(1)
                        .ok_or_else(|| err("snappy: literal length overflow"))?
                };
                let lit_end = pos
                    .checked_add(len)
                    .ok_or_else(|| err("snappy: literal out of bounds"))?;
                let out_end = out
                    .len()
                    .checked_add(len)
                    .ok_or_else(|| err("snappy: literal out of bounds"))?;
                if out_end > uncompressed_len {
                    return Err(err("snappy: literal out of bounds"));
                }
                let lit = src
                    .get(pos..lit_end)
                    .ok_or_else(|| err("snappy: literal out of bounds"))?;
                out.extend_from_slice(lit);
                pos = lit_end;
            }
            kind => {
                // Copy with 1-, 2-, or 4-byte offset
                let (len, offset) = match kind {
                    1 => {
                        if pos >= src.len() {
                            return Err(err("snappy: truncated copy-1"));
                        }
                        let len = usize::from((tag >> 2) & 0x07) + 4;
                        let off = (usize::from(tag & 0xe0) << 3) | usize::from(src[pos]);
                        pos += 1;
                        (len, off)
                    }
                    2 => {
                        if pos + 2 > src.len() {
                            return Err(err("snappy: truncated copy-2"));
                        }
                        let len = usize::from(tag >> 2) + 1;
                        let off = usize::from(u16::from_le_bytes([src[pos], src[pos + 1]]));
                        pos += 2;
                        (len, off)
                    }
                    3 => {
                        if pos + 4 > src.len() {
                            return Err(err("snappy: truncated copy-4"));
                        }
                        let len = usize::from(tag >> 2) + 1;
                        let off = usize::try_from(u32::from_le_bytes([
                            src[pos],
                            src[pos + 1],
                            src[pos + 2],
                            src[pos + 3],
                        ]))
                        .map_err(|_| err("snappy: copy-4 offset overflow"))?;
                        pos += 4;
                        (len, off)
                    }
                    _ => unreachable!(),
                };
                if offset == 0 || offset > out.len() || out.len() + len > uncompressed_len {
                    return Err(err("snappy: copy out of bounds"));
                }
                for _ in 0..len {
                    let b = out[out.len() - offset];
                    out.push(b);
                }
            }
        }
    }
    if out.len() != uncompressed_len {
        return Err(err("snappy: length mismatch"));
    }
    Ok(out)
}

/// Reads logical records from a LevelDB WAL (`.log`) or `MANIFEST-*` file.
fn read_wal_records(data: &[u8]) -> Vec<Vec<u8>> {
    let mut records = Vec::new();
    let mut current: Option<Vec<u8>> = None;
    let mut block_start = 0usize;
    while block_start < data.len() {
        let block_end = (block_start + WAL_BLOCK_SIZE).min(data.len());
        let mut pos = block_start;
        while pos + WAL_HEADER_SIZE <= block_end {
            let len = usize::from(u16::from_le_bytes([data[pos + 4], data[pos + 5]]));
            let kind = data[pos + 6];
            pos += WAL_HEADER_SIZE;
            if kind == 0 && len == 0 {
                break; // zero-padded trailer at end of block
            }
            if pos + len > block_end {
                current = None;
                break;
            }
            let payload = &data[pos..pos + len];
            pos += len;
            match kind {
                1 => {
                    // kFullType
                    current = None;
                    records.push(payload.to_vec());
                }
                2 => {
                    // kFirstType
                    current = Some(payload.to_vec());
                }
                3 => {
                    // kMiddleType
                    if let Some(buf) = &mut current {
                        buf.extend_from_slice(payload);
                    }
                }
                4 => {
                    // kLastType
                    if let Some(mut buf) = current.take() {
                        buf.extend_from_slice(payload);
                        records.push(buf);
                    }
                }
                _ => {
                    current = None;
                }
            }
        }
        block_start += WAL_BLOCK_SIZE;
    }
    records
}

#[derive(Default)]
struct ManifestState {
    live_tables: BTreeSet<u64>,
    log_number: u64,
    prev_log_number: u64,
}

/// Parses `CURRENT` + `MANIFEST-*` to identify live SSTable file numbers and active WAL floor.
fn read_manifest(dir: &Path) -> Option<ManifestState> {
    let current = fs::read_to_string(dir.join("CURRENT")).ok()?;
    let name = current.trim();
    if name.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    let data = fs::read(dir.join(name)).ok()?;
    let mut state = ManifestState::default();
    for rec in read_wal_records(&data) {
        let mut pos = 0usize;
        while pos < rec.len() {
            let Some((tag, n)) = decode_varint(&rec[pos..]) else {
                break;
            };
            pos += n;
            match tag {
                1 => {
                    // kComparator: length-prefixed slice
                    let Some((len, n)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos = pos.saturating_add(n).saturating_add(len as usize);
                }
                2 => {
                    // kLogNumber
                    let Some((v, n)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    state.log_number = v;
                    pos += n;
                }
                3 | 4 => {
                    // kNextFileNumber | kLastSequence
                    let Some((_, n)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos += n;
                }
                5 => {
                    // kCompactPointer: level (varint) + internal_key (slice)
                    let Some((_, n1)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos += n1;
                    let Some((len, n2)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos = pos.saturating_add(n2).saturating_add(len as usize);
                }
                6 => {
                    // kDeletedFile: level (varint) + file_number (varint)
                    let Some((_, n1)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos += n1;
                    let Some((fnum, n2)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos += n2;
                    state.live_tables.remove(&fnum);
                }
                7 => {
                    // kNewFile: level + file_number + file_size + smallest (slice) + largest (slice)
                    let Some((_, n1)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos += n1;
                    let Some((fnum, n2)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos += n2;
                    let Some((_, n3)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos += n3;
                    let Some((s_len, n4)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos = pos.saturating_add(n4).saturating_add(s_len as usize);
                    if pos > rec.len() {
                        break;
                    }
                    let Some((l_len, n5)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos = pos.saturating_add(n5).saturating_add(l_len as usize);
                    state.live_tables.insert(fnum);
                }
                9 => {
                    // kPrevLogNumber
                    let Some((v, n)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    state.prev_log_number = v;
                    pos += n;
                }
                _ => break,
            }
        }
    }
    Some(state)
}

fn read_block(file: &[u8], offset: usize, size: usize) -> io::Result<Vec<u8>> {
    let end = offset
        .checked_add(size)
        .and_then(|e| e.checked_add(BLOCK_TRAILER_SIZE))
        .ok_or_else(|| err("sstable: block handle overflow"))?;
    if end > file.len() {
        return Err(err("sstable: block out of bounds"));
    }
    let raw = &file[offset..offset + size];
    match file[offset + size] {
        0 => Ok(raw.to_vec()),       // kNoCompression
        1 => snappy_decompress(raw), // kSnappyCompression
        c => Err(err(format!("sstable: unsupported compression {c}"))),
    }
}

#[inline]
fn read_le_u32(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

#[inline]
fn read_le_i32(buf: &[u8], offset: usize) -> Option<i32> {
    let bytes: [u8; 4] = buf.get(offset..offset.checked_add(4)?)?.try_into().ok()?;
    Some(i32::from_le_bytes(bytes))
}

#[inline]
fn read_le_u64(buf: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = buf.get(offset..offset.checked_add(8)?)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

/// Iterates all `(key, value)` entries in a decompressed LevelDB block.
fn parse_block(block: &[u8]) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
    if block.len() < 4 {
        return Err(err("sstable: block too small"));
    }
    let num_restarts = read_le_u32(block, block.len() - 4)
        .ok_or_else(|| err("sstable: block too small"))? as usize;
    let restarts_bytes = num_restarts
        .checked_mul(4)
        .and_then(|n| n.checked_add(4))
        .ok_or_else(|| err("sstable: restart overflow"))?;
    if restarts_bytes > block.len() {
        return Err(err("sstable: restarts out of bounds"));
    }
    let limit = block.len() - restarts_bytes;
    let mut entries = Vec::new();
    let mut key = Vec::new();
    let mut pos = 0usize;
    while pos < limit {
        let (shared, n1) =
            decode_varint(&block[pos..limit]).ok_or_else(|| err("sstable: truncated shared"))?;
        pos += n1;
        let (non_shared, n2) = decode_varint(&block[pos..limit])
            .ok_or_else(|| err("sstable: truncated non_shared"))?;
        pos += n2;
        let (val_len, n3) =
            decode_varint(&block[pos..limit]).ok_or_else(|| err("sstable: truncated val_len"))?;
        pos += n3;
        let shared = usize::try_from(shared).map_err(|_| err("sstable: entry overflow"))?;
        let non_shared = usize::try_from(non_shared).map_err(|_| err("sstable: entry overflow"))?;
        let val_len = usize::try_from(val_len).map_err(|_| err("sstable: entry overflow"))?;
        let key_end = pos
            .checked_add(non_shared)
            .ok_or_else(|| err("sstable: entry overflow"))?;
        let val_end = key_end
            .checked_add(val_len)
            .ok_or_else(|| err("sstable: entry overflow"))?;
        if shared > key.len() || val_end > limit {
            return Err(err("sstable: entry out of bounds"));
        }
        let non_shared_bytes = block
            .get(pos..key_end)
            .ok_or_else(|| err("sstable: entry out of bounds"))?;
        let val_bytes = block
            .get(key_end..val_end)
            .ok_or_else(|| err("sstable: entry out of bounds"))?;
        key.truncate(shared);
        key.extend_from_slice(non_shared_bytes);
        let val = val_bytes.to_vec();
        pos = val_end;
        entries.push((key.clone(), val));
    }
    Ok(entries)
}

fn decode_block_handle(buf: &[u8]) -> Option<(usize, usize, usize)> {
    let (off, n1) = decode_varint(buf)?;
    let (size, n2) = decode_varint(&buf[n1..])?;
    Some((
        usize::try_from(off).ok()?,
        usize::try_from(size).ok()?,
        n1 + n2,
    ))
}

/// Inserts an entry keyed by `user_key` keeping the record with the highest LevelDB sequence number.
fn record_entry(
    out: &mut BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)>,
    user_key: Vec<u8>,
    seq: u64,
    val: Option<Vec<u8>>,
) {
    match out.get_mut(&user_key) {
        Some((cur_seq, cur_val)) if seq >= *cur_seq => {
            *cur_seq = seq;
            *cur_val = val;
        }
        Some(_) => {}
        None => {
            out.insert(user_key, (seq, val));
        }
    }
}

fn read_sstable(
    path: &Path,
    out: &mut BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)>,
) -> io::Result<()> {
    let file = fs::read(path)?;
    if file.len() < FOOTER_SIZE {
        return Err(err("sstable: file too small"));
    }
    let footer = &file[file.len() - FOOTER_SIZE..];
    let magic =
        read_le_u64(footer, FOOTER_SIZE - 8).ok_or_else(|| err("sstable: file too small"))?;
    if magic != TABLE_MAGIC {
        return Err(err("sstable: bad magic"));
    }
    let (_, _, meta_len) =
        decode_block_handle(footer).ok_or_else(|| err("sstable: bad metaindex handle"))?;
    let (idx_off, idx_size, _) =
        decode_block_handle(&footer[meta_len..]).ok_or_else(|| err("sstable: bad index handle"))?;
    let index_block = read_block(&file, idx_off, idx_size)?;
    for (_, handle_bytes) in parse_block(&index_block)? {
        let Some((off, size, _)) = decode_block_handle(&handle_bytes) else {
            continue;
        };
        let data_block = read_block(&file, off, size)?;
        for (ikey, val) in parse_block(&data_block)? {
            if ikey.len() < 8 {
                continue;
            }
            let Some(trailer) = read_le_u64(&ikey, ikey.len() - 8) else {
                continue;
            };
            let kind = trailer & 0xff;
            let seq = trailer >> 8;
            let user_key = ikey[..ikey.len() - 8].to_vec();
            match kind {
                1 => record_entry(out, user_key, seq, Some(val)), // kTypeValue
                0 => record_entry(out, user_key, seq, None),      // kTypeDeletion
                _ => {}
            }
        }
    }
    Ok(())
}

fn read_wal(path: &Path, out: &mut BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)>) -> io::Result<()> {
    let data = fs::read(path)?;
    for rec in read_wal_records(&data) {
        if rec.len() < 12 {
            continue;
        }
        let (Some(mut seq), Some(count)) = (read_le_u64(&rec, 0), read_le_u32(&rec, 8)) else {
            continue;
        };
        let mut pos = 12usize;
        for _ in 0..count {
            if pos >= rec.len() {
                break;
            }
            let tag = rec[pos];
            pos += 1;
            let Some((klen, n1)) = decode_varint(&rec[pos..]) else {
                break;
            };
            pos += n1;
            let Ok(klen) = usize::try_from(klen) else {
                break;
            };
            let Some(key_end) = pos.checked_add(klen) else {
                break;
            };
            let Some(key_slice) = rec.get(pos..key_end) else {
                break;
            };
            let key = key_slice.to_vec();
            pos = key_end;
            match tag {
                1 => {
                    // kTypeValue
                    let Some((vlen, n2)) = decode_varint(&rec[pos..]) else {
                        break;
                    };
                    pos += n2;
                    let Ok(vlen) = usize::try_from(vlen) else {
                        break;
                    };
                    let Some(val_end) = pos.checked_add(vlen) else {
                        break;
                    };
                    let Some(val_slice) = rec.get(pos..val_end) else {
                        break;
                    };
                    let val = val_slice.to_vec();
                    pos = val_end;
                    record_entry(out, key, seq, Some(val));
                }
                0 => {
                    // kTypeDeletion
                    record_entry(out, key, seq, None);
                }
                _ => break,
            }
            seq = seq.saturating_add(1);
        }
    }
    Ok(())
}

fn file_number(path: &Path) -> Option<u64> {
    path.file_stem()?.to_str()?.parse::<u64>().ok()
}

/// Reads all live `(key, value)` pairs from a LevelDB directory (`*.ldb`/`*.sst` + `*.log`).
pub fn read_db(dir: &Path) -> io::Result<BTreeMap<Vec<u8>, Vec<u8>>> {
    let manifest = read_manifest(dir);
    let mut tables: Vec<(u64, PathBuf)> = Vec::new();
    let mut logs: Vec<(u64, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let Some(num) = file_number(&path) else {
            continue;
        };
        match ext {
            "ldb" | "sst" => {
                if manifest
                    .as_ref()
                    .is_none_or(|m| m.live_tables.is_empty() || m.live_tables.contains(&num))
                {
                    tables.push((num, path));
                }
            }
            "log"
                if manifest.as_ref().is_none_or(|m| {
                    num >= m.log_number || (m.prev_log_number != 0 && num == m.prev_log_number)
                }) =>
            {
                logs.push((num, path));
            }
            _ => {}
        }
    }
    tables.sort_by_key(|(n, _)| *n);
    logs.sort_by_key(|(n, _)| *n);

    let mut merged: BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)> = BTreeMap::new();
    for (_, p) in tables {
        read_sstable(&p, &mut merged)?;
    }
    for (_, p) in logs {
        read_wal(&p, &mut merged)?;
    }
    Ok(merged
        .into_iter()
        .filter_map(|(k, (_, v))| v.map(|val| (k, val)))
        .collect())
}

const CRC_MASK_DELTA: u32 = 0xa282_ead8;

/// Castagnoli CRC32C (RFC 3720 polynomial `0x82F63B78` reflected), matching LevelDB's checksums.
pub fn crc32c(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0x82f6_3b78;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// LevelDB's masked CRC32C (`((crc >> 15) | (crc << 17)) + 0xa282ead8`).
#[inline]
pub const fn mask_crc(crc: u32) -> u32 {
    crc.rotate_right(15).wrapping_add(CRC_MASK_DELTA)
}

fn read_wal_records_strict(name: &str, data: &[u8]) -> io::Result<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut block_start = 0usize;
    let mut frag = Vec::new();
    let mut in_frag = false;
    while block_start < data.len() {
        let block_end = (block_start + WAL_BLOCK_SIZE).min(data.len());
        let is_last_block = block_end == data.len();
        let mut pos = block_start;
        while pos + WAL_HEADER_SIZE <= block_end {
            let stored_crc = read_le_u32(data, pos)
                .ok_or_else(|| err(format!("Truncated WAL header in {name}")))?;
            let len = usize::from(u16::from_le_bytes([data[pos + 4], data[pos + 5]]));
            let kind = data[pos + 6];
            if kind == 0 && len == 0 && stored_crc == 0 {
                break; // zero-padded tail
            }
            if !(1..=4).contains(&kind) {
                return Err(err(format!("Invalid WAL record type {kind} in {name}")));
            }
            if pos + WAL_HEADER_SIZE + len > block_end {
                // LevelDB tolerates a truncated final WAL record at EOF after an interrupted write.
                if is_last_block {
                    return Ok(out);
                }
                return Err(err(format!("Corrupt WAL record length {len} in {name}")));
            }
            let expected_crc = mask_crc(crc32c(&data[pos + 6..pos + WAL_HEADER_SIZE + len]));
            if stored_crc != expected_crc {
                return Err(err(format!("WAL CRC mismatch in {name}")));
            }
            let payload = &data[pos + WAL_HEADER_SIZE..pos + WAL_HEADER_SIZE + len];
            match kind {
                1 => {
                    if in_frag {
                        return Err(err(format!(
                            "Unfinished WAL fragment before FULL record in {name}"
                        )));
                    }
                    out.push(payload.to_vec());
                }
                2 => {
                    if in_frag {
                        return Err(err(format!(
                            "Unfinished WAL fragment before FIRST record in {name}"
                        )));
                    }
                    frag.clear();
                    frag.extend_from_slice(payload);
                    in_frag = true;
                }
                3 => {
                    if !in_frag {
                        return Err(err(format!("Unexpected WAL MIDDLE record in {name}")));
                    }
                    frag.extend_from_slice(payload);
                }
                4 => {
                    if !in_frag {
                        return Err(err(format!("Unexpected WAL LAST record in {name}")));
                    }
                    frag.extend_from_slice(payload);
                    out.push(std::mem::take(&mut frag));
                    in_frag = false;
                }
                _ => unreachable!(),
            }
            pos += WAL_HEADER_SIZE + len;
        }
        block_start += WAL_BLOCK_SIZE;
    }
    Ok(out)
}

fn read_varint32_strict(buf: &[u8], pos: &mut usize) -> Option<u32> {
    let mut res = 0u32;
    let mut shift = 0u32;
    while shift <= 28 {
        let b = *buf.get(*pos)?;
        *pos += 1;
        res |= u32::from(b & 0x7f) << shift;
        if b < 0x80 {
            return Some(res);
        }
        shift += 7;
    }
    None
}

fn read_varint64_strict(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let (v, n) = decode_varint(&buf[*pos..])?;
    *pos += n;
    Some(v)
}

fn read_len_prefixed_strict<'a>(buf: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(read_varint32_strict(buf, pos)?).ok()?;
    let end = pos.checked_add(len)?;
    let slice = buf.get(*pos..end)?;
    *pos = end;
    Some(slice)
}

fn read_manifest_strict(dir: &Path) -> io::Result<Option<ManifestState>> {
    let current_file = dir.join("CURRENT");
    if !current_file.is_file() {
        return Ok(None);
    }
    let dir_name = dir.file_name().unwrap_or_default().to_string_lossy();
    let current_raw = fs::read_to_string(&current_file)?;
    let current = current_raw.trim();
    if current.is_empty()
        || current.contains('/')
        || current.contains('\\')
        || current.contains("..")
    {
        return Err(err(format!("Invalid CURRENT pointer in {dir_name}")));
    }
    let manifest_file = dir.join(current);
    if !manifest_file.is_file() {
        return Err(err(format!(
            "Missing LevelDB manifest {current} in {dir_name}"
        )));
    }
    let data = fs::read(&manifest_file)?;
    let records = read_wal_records_strict(current, &data)?;
    if records.is_empty() {
        return Err(err(format!(
            "Empty LevelDB manifest {current} in {dir_name}"
        )));
    }
    let mut state = ManifestState::default();
    let mut parsed_any = false;
    for rec in records {
        let mut pos = 0usize;
        while pos < rec.len() {
            let tag = read_varint32_strict(&rec, &mut pos)
                .ok_or_else(|| err(format!("Truncated MANIFEST tag in {current}")))?;
            match tag {
                1 => {
                    read_len_prefixed_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST comparator in {current}"))
                    })?;
                }
                2 => {
                    state.log_number = read_varint64_strict(&rec, &mut pos)
                        .ok_or_else(|| err(format!("Truncated MANIFEST logNumber in {current}")))?;
                    parsed_any = true;
                }
                3 | 4 => {
                    read_varint64_strict(&rec, &mut pos)
                        .ok_or_else(|| err(format!("Truncated MANIFEST scalar in {current}")))?;
                }
                5 => {
                    read_varint32_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST compact level in {current}"))
                    })?;
                    read_len_prefixed_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST compact key in {current}"))
                    })?;
                }
                6 => {
                    read_varint32_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST deleted level in {current}"))
                    })?;
                    let num = read_varint64_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST deleted number in {current}"))
                    })?;
                    state.live_tables.remove(&num);
                    parsed_any = true;
                }
                7 => {
                    read_varint32_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST new-file level in {current}"))
                    })?;
                    let num = read_varint64_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST new-file number in {current}"))
                    })?;
                    read_varint64_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST new-file size in {current}"))
                    })?;
                    read_len_prefixed_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST smallest key in {current}"))
                    })?;
                    read_len_prefixed_strict(&rec, &mut pos).ok_or_else(|| {
                        err(format!("Truncated MANIFEST largest key in {current}"))
                    })?;
                    state.live_tables.insert(num);
                    parsed_any = true;
                }
                9 => {
                    state.prev_log_number =
                        read_varint64_strict(&rec, &mut pos).ok_or_else(|| {
                            err(format!("Truncated MANIFEST prevLogNumber in {current}"))
                        })?;
                    parsed_any = true;
                }
                _ => {
                    return Err(err(format!("Unknown MANIFEST tag {tag} in {current}")));
                }
            }
        }
    }
    if !parsed_any {
        return Err(err(format!("No valid edits in LevelDB manifest {current}")));
    }
    Ok(Some(state))
}

fn read_block_strict(name: &str, file: &[u8], offset: usize, size: usize) -> io::Result<Vec<u8>> {
    let end = offset
        .checked_add(size)
        .and_then(|e| e.checked_add(BLOCK_TRAILER_SIZE))
        .ok_or_else(|| err(format!("Out-of-bounds SSTable block in {name}")))?;
    if end > file.len() {
        return Err(err(format!("Truncated SSTable block trailer in {name}")));
    }
    let stored_crc = read_le_u32(file, offset + size + 1)
        .ok_or_else(|| err(format!("Truncated SSTable block trailer in {name}")))?;
    let expected_crc = mask_crc(crc32c(&file[offset..offset + size + 1]));
    if stored_crc != expected_crc {
        return Err(err(format!("SSTable CRC mismatch in {name}")));
    }
    let raw = &file[offset..offset + size];
    match file[offset + size] {
        0 => Ok(raw.to_vec()),
        1 => snappy_decompress(raw).map_err(|_| err(format!("Corrupt Snappy block in {name}"))),
        c => Err(err(format!(
            "Unsupported SSTable compression {c} in {name}"
        ))),
    }
}

fn read_sstable_strict(
    path: &Path,
    out: &mut BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)>,
) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let file = fs::read(path)?;
    if file.len() < FOOTER_SIZE {
        return Err(err(format!("Truncated SSTable {name}")));
    }
    let footer = &file[file.len() - FOOTER_SIZE..];
    let magic = read_le_u64(footer, FOOTER_SIZE - 8)
        .ok_or_else(|| err(format!("Truncated SSTable {name}")))?;
    if magic != TABLE_MAGIC {
        return Err(err(format!("Invalid LevelDB magic in {name}")));
    }
    let (_, _, meta_len) = decode_block_handle(footer)
        .ok_or_else(|| err(format!("Bad metaindex handle in {name}")))?;
    let (idx_off, idx_size, _) = decode_block_handle(&footer[meta_len..])
        .ok_or_else(|| err(format!("Bad index handle in {name}")))?;
    let index_block = read_block_strict(&name, &file, idx_off, idx_size)?;
    for (_, handle_bytes) in parse_block(&index_block)? {
        let (off, size, _) = decode_block_handle(&handle_bytes)
            .ok_or_else(|| err(format!("Bad data block handle in {name}")))?;
        let data_block = read_block_strict(&name, &file, off, size)?;
        for (ikey, val) in parse_block(&data_block)? {
            if ikey.len() < 8 {
                return Err(err(format!("Truncated internal key in {name}")));
            }
            let trailer = read_le_u64(&ikey, ikey.len() - 8)
                .ok_or_else(|| err(format!("Truncated internal key in {name}")))?;
            let kind = trailer & 0xff;
            let seq = trailer >> 8;
            let user_key = ikey[..ikey.len() - 8].to_vec();
            if user_key.is_empty() || user_key[0] == 1 {
                continue;
            }
            match kind {
                1 => record_entry(out, user_key, seq, Some(val)),
                0 => record_entry(out, user_key, seq, None),
                _ => return Err(err(format!("Invalid value type {kind} in {name}"))),
            }
        }
    }
    Ok(())
}

fn read_wal_strict(
    path: &Path,
    out: &mut BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)>,
) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let data = fs::read(path)?;
    for batch in read_wal_records_strict(&name, &data)? {
        if batch.len() < 12 {
            return Err(err(format!("Truncated WAL WriteBatch in {name}")));
        }
        let mut seq = read_le_u64(&batch, 0)
            .ok_or_else(|| err(format!("Truncated WAL WriteBatch in {name}")))?;
        let count = read_le_i32(&batch, 8)
            .ok_or_else(|| err(format!("Truncated WAL WriteBatch in {name}")))?;
        if count < 0 {
            return Err(err(format!("Negative WriteBatch count in {name}")));
        }
        let mut pos = 12usize;
        for _ in 0..count {
            let tag = *batch
                .get(pos)
                .ok_or_else(|| err(format!("Truncated WriteBatch op in {name}")))?;
            pos += 1;
            match tag {
                1 => {
                    let key = read_len_prefixed_strict(&batch, &mut pos)
                        .ok_or_else(|| err(format!("Truncated WriteBatch key in {name}")))?;
                    let val = read_len_prefixed_strict(&batch, &mut pos)
                        .ok_or_else(|| err(format!("Truncated WriteBatch value in {name}")))?;
                    if !key.is_empty() && key[0] != 1 {
                        record_entry(out, key.to_vec(), seq, Some(val.to_vec()));
                    }
                }
                0 => {
                    let key = read_len_prefixed_strict(&batch, &mut pos)
                        .ok_or_else(|| err(format!("Truncated WriteBatch delete key in {name}")))?;
                    if !key.is_empty() && key[0] != 1 {
                        record_entry(out, key.to_vec(), seq, None);
                    }
                }
                _ => return Err(err(format!("Unknown WriteBatch op {tag} in {name}"))),
            }
            seq = seq.saturating_add(1);
        }
    }
    Ok(())
}

/// Strict fail-closed LevelDB reader for migration & backup restore: verifies CRC32C on every
/// SSTable block and WAL/MANIFEST record, validates all MANIFEST edits and verifies every live
/// table exists, and skips Rime metadata keys (`\x01...`).
pub fn read_db_strict(dir: &Path) -> io::Result<BTreeMap<Vec<u8>, Vec<u8>>> {
    if !dir.is_dir() {
        return Ok(BTreeMap::new());
    }
    let dir_name = dir.file_name().unwrap_or_default().to_string_lossy();
    let manifest = read_manifest_strict(dir)?;
    let mut sst_by_num: BTreeMap<u64, PathBuf> = BTreeMap::new();
    let mut logs: Vec<(u64, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let Some(num) = file_number(&path) else {
            continue;
        };
        match ext {
            "ldb" | "sst" => {
                sst_by_num.insert(num, path);
            }
            "log"
                if manifest
                    .as_ref()
                    .is_none_or(|m| num >= m.log_number || num == m.prev_log_number) =>
            {
                logs.push((num, path));
            }
            _ => {}
        }
    }
    let sst_files: Vec<PathBuf> = if let Some(ref m) = manifest {
        let mut out = Vec::with_capacity(m.live_tables.len());
        for &num in &m.live_tables {
            let p = sst_by_num
                .get(&num)
                .ok_or_else(|| err(format!("Missing LevelDB live table {num} in {dir_name}")))?;
            out.push(p.clone());
        }
        out
    } else {
        sst_by_num.into_values().collect()
    };
    logs.sort_by_key(|(n, _)| *n);

    let mut merged: BTreeMap<Vec<u8>, (u64, Option<Vec<u8>>)> = BTreeMap::new();
    for p in sst_files {
        read_sstable_strict(&p, &mut merged)?;
    }
    for (_, p) in logs {
        read_wal_strict(&p, &mut merged)?;
    }
    Ok(merged
        .into_iter()
        .filter_map(|(k, (_, v))| v.map(|val| (k, val)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc_varint(mut v: u64, out: &mut Vec<u8>) {
        while v >= 0x80 {
            out.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn build_block(entries: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut prev: &[u8] = &[];
        for &(k, v) in entries {
            let shared = prev.iter().zip(k).take_while(|(a, b)| a == b).count();
            enc_varint(shared as u64, &mut buf);
            enc_varint((k.len() - shared) as u64, &mut buf);
            enc_varint(v.len() as u64, &mut buf);
            buf.extend_from_slice(&k[shared..]);
            buf.extend_from_slice(v);
            prev = k;
        }
        buf.extend_from_slice(&0u32.to_le_bytes()); // restart[0] = 0
        buf.extend_from_slice(&1u32.to_le_bytes()); // num_restarts = 1
        buf
    }

    fn build_sstable(entries: &[(&[u8], u64, u8, &[u8])], snappy: bool) -> Vec<u8> {
        let ikeys: Vec<(Vec<u8>, &[u8])> = entries
            .iter()
            .map(|&(k, seq, kind, v)| {
                let mut ik = k.to_vec();
                ik.extend_from_slice(&((seq << 8) | u64::from(kind)).to_le_bytes());
                (ik, v)
            })
            .collect();
        let refs: Vec<(&[u8], &[u8])> = ikeys.iter().map(|(k, v)| (k.as_slice(), *v)).collect();
        let data_plain = build_block(&refs);
        let (data_payload, comp) = if snappy {
            // Simple Snappy encoding: uncompressed_len + one literal chunk
            let mut s = Vec::new();
            enc_varint(data_plain.len() as u64, &mut s);
            assert!(data_plain.len() <= 255);
            s.push(60 << 2); // literal len in 1 following byte
            s.push((data_plain.len() - 1) as u8);
            s.extend_from_slice(&data_plain);
            (s, 1u8)
        } else {
            (data_plain, 0u8)
        };

        let mut file = Vec::new();
        let data_off = 0usize;
        let data_size = data_payload.len();
        file.extend_from_slice(&data_payload);
        file.push(comp);
        file.extend_from_slice(&0u32.to_le_bytes());

        let mut data_handle = Vec::new();
        enc_varint(data_off as u64, &mut data_handle);
        enc_varint(data_size as u64, &mut data_handle);
        let index_plain = build_block(&[(ikeys.last().unwrap().0.as_slice(), &data_handle)]);
        let idx_off = file.len();
        let idx_size = index_plain.len();
        file.extend_from_slice(&index_plain);
        file.push(0);
        file.extend_from_slice(&0u32.to_le_bytes());

        let mut footer = Vec::new();
        enc_varint(0, &mut footer); // metaindex off
        enc_varint(0, &mut footer); // metaindex size
        enc_varint(idx_off as u64, &mut footer);
        enc_varint(idx_size as u64, &mut footer);
        footer.resize(FOOTER_SIZE - 8, 0);
        footer.extend_from_slice(&TABLE_MAGIC.to_le_bytes());
        file.extend_from_slice(&footer);
        file
    }

    fn build_wal_record(seq: u64, ops: &[(u8, &[u8], &[u8])]) -> Vec<u8> {
        let mut batch = Vec::new();
        batch.extend_from_slice(&seq.to_le_bytes());
        batch.extend_from_slice(&(ops.len() as u32).to_le_bytes());
        for &(tag, k, v) in ops {
            batch.push(tag);
            enc_varint(k.len() as u64, &mut batch);
            batch.extend_from_slice(k);
            if tag == 1 {
                enc_varint(v.len() as u64, &mut batch);
                batch.extend_from_slice(v);
            }
        }
        let mut rec = Vec::new();
        rec.extend_from_slice(&0u32.to_le_bytes()); // CRC (unused)
        rec.extend_from_slice(&(batch.len() as u16).to_le_bytes());
        rec.push(1); // kFullType
        rec.extend_from_slice(&batch);
        rec
    }

    #[test]
    fn snappy_decompresses_literals_and_overlapping_copies() {
        // Output: "ab" + copy(offset=2, len=6) -> "abababab" + copy2(offset=4, len=4) -> "abababababab"
        let mut src = Vec::new();
        enc_varint(12, &mut src);
        src.push(1 << 2); // literal len 2
        src.extend_from_slice(b"ab");
        src.push(((6 - 4) << 2) | 1); // copy-1 len=6, off high=0
        src.push(2); // off low=2
        src.push(((4 - 1) << 2) | 2); // copy-2 len=4
        src.extend_from_slice(&4u16.to_le_bytes());
        assert_eq!(snappy_decompress(&src).unwrap(), b"abababababab");
    }

    #[test]
    fn reads_snappy_sstable_and_wal_with_updates_and_deletions() {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/leveldb-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();

        let ldb = build_sstable(
            &[
                (b"ce shi \t\xe6\xb5\x8b\xe8\xaf\x95", 1, 1, b"c=2 d=2 t=5"),
                (b"ni hao \t\xe4\xbd\xa0\xe5\xa5\xbd", 2, 1, b"c=1 d=1 t=3"),
                (b"shan \t\xe5\x88\xa0", 3, 1, b"c=1 d=1 t=4"),
            ],
            true,
        );
        fs::write(d.join("000005.ldb"), ldb).unwrap();

        let wal = build_wal_record(
            4,
            &[
                (1, b"ni hao \t\xe4\xbd\xa0\xe5\xa5\xbd", b"c=5 d=5 t=9"),
                (0, b"shan \t\xe5\x88\xa0", b""),
                (1, b"xin \t\xe6\x96\xb0", b"c=1 d=1 t=10"),
            ],
        );
        fs::write(d.join("000006.log"), wal).unwrap();

        let got = read_db(&d).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(
            got.get(b"ce shi \t\xe6\xb5\x8b\xe8\xaf\x95".as_slice())
                .unwrap(),
            b"c=2 d=2 t=5"
        );
        assert_eq!(
            got.get(b"ni hao \t\xe4\xbd\xa0\xe5\xa5\xbd".as_slice())
                .unwrap(),
            b"c=5 d=5 t=9"
        );
        assert_eq!(
            got.get(b"xin \t\xe6\x96\xb0".as_slice()).unwrap(),
            b"c=1 d=1 t=10"
        );
        assert!(!got.contains_key(b"shan \t\xe5\x88\xa0".as_slice()));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn crc32c_matches_rfc3720_and_strict_reader_rejects_bad_crc() {
        assert_eq!(crc32c(b"123456789"), 0xe306_9283);
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/leveldb-strict-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();

        // build_sstable writes 0 CRC, so read_db_strict must reject it with CRC mismatch
        let ldb = build_sstable(
            &[(b"ni hao \t\xe4\xbd\xa0\xe5\xa5\xbd", 1, 1, b"c=2 t=5")],
            false,
        );
        fs::write(d.join("000001.ldb"), ldb).unwrap();
        let e = read_db_strict(&d).unwrap_err();
        assert!(e.to_string().contains("CRC"), "{e}");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn rejects_overflowing_varint_lengths_in_block_and_wal_without_panicking() {
        // Malformed block: shared=0, non_shared=u64::MAX (10-byte varint), val_len=0, 0 restarts.
        // Without checked arithmetic, `pos + non_shared + val_len` wraps in release mode and panics on slice.
        let mut malformed_block = vec![0u8];
        malformed_block.extend_from_slice(&[0xff; 9]);
        malformed_block.push(0x01); // u64::MAX
        malformed_block.push(0x00); // val_len = 0
        malformed_block.extend_from_slice(&0u32.to_le_bytes()); // num_restarts = 0
        assert!(parse_block(&malformed_block).is_err());

        // Malformed WAL batch: seq=1, count=1, tag=1 (value), klen=u64::MAX.
        let mut batch = Vec::new();
        batch.extend_from_slice(&1u64.to_le_bytes());
        batch.extend_from_slice(&1u32.to_le_bytes());
        batch.push(1);
        batch.extend_from_slice(&[0xff; 9]);
        batch.push(0x01);
        let mut wal = Vec::new();
        wal.extend_from_slice(&0u32.to_le_bytes());
        wal.extend_from_slice(&(batch.len() as u16).to_le_bytes());
        wal.push(1);
        wal.extend_from_slice(&batch);

        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../../target/test-tmp/leveldb-overflow-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("000001.log"), wal).unwrap();
        assert!(read_db(&d).unwrap().is_empty());
        fs::remove_dir_all(&d).unwrap();
    }
}
