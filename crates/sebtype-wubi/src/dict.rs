// SebType core: mmapped binary Wubi 86 lexicon reader (wb86.dict, SBWB v1). Apache-2.0, SebType.

use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

use crate::mmap::Mapping;

pub const FLAG_SINGLE_CHAR: u8 = 1 << 0;
pub const FLAG_PHRASE: u8 = 1 << 1;
pub const FLAG_SYMBOL: u8 = 1 << 2;

const HEADER_SIZE: usize = 24;
const SECTION_DESC_SIZE: usize = 16;
const ENTRY_HEADER_SIZE: usize = 16;
const WB_ENTRY_SIZE: usize = 12;
const REV_HEADER_SIZE: usize = 16;
const WB_REV_ENTRY_SIZE: usize = 16;
const CONV_HEADER_SIZE: usize = 32;
const CONV_CHAR_SIZE: usize = 8;
const CONV_PHRASE_SIZE: usize = 12;

pub fn is_han(cp: char) -> bool {
    let c = cp as u32;
    (0x3400..=0x4dbf).contains(&c)
        || (0x4e00..=0x9fff).contains(&c)
        || (0xf900..=0xfaff).contains(&c)
        || (0x20000..=0x3134f).contains(&c)
}

pub fn is_all_han(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_han)
}

pub fn is_valid_wubi_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    !bytes.is_empty() && bytes.len() <= 4 && bytes.iter().all(|&b| (b'a'..=b'y').contains(&b))
}

pub fn is_valid_wubi_pattern(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    !bytes.is_empty() && bytes.len() <= 4 && bytes.iter().all(|&b| (b'a'..=b'z').contains(&b))
}

/// Packs a 1..4 char `'a'..='y'` Wubi 86 code into 20 bits preserving ASCII sort order; returns 0 if invalid.
pub fn pack_code(code: &str) -> u32 {
    if !is_valid_wubi_code(code) {
        return 0;
    }
    let mut key = 0u32;
    for (i, &b) in code.as_bytes().iter().enumerate() {
        key |= ((b - b'a' + 1) as u32) << ((3 - i) * 5);
    }
    key
}

pub const fn code_length(key: u32) -> u8 {
    if key == 0 {
        0
    } else if (key & 0x1f) != 0 {
        4
    } else if ((key >> 5) & 0x1f) != 0 {
        3
    } else if ((key >> 10) & 0x1f) != 0 {
        2
    } else {
        1
    }
}

pub fn unpack_code(key: u32) -> String {
    let mut out = String::with_capacity(4);
    for i in 0..4 {
        let v = (key >> ((3 - i) * 5)) & 0x1f;
        if v == 0 {
            break;
        }
        if v <= 25 {
            out.push((b'a' + (v as u8) - 1) as char);
        }
    }
    out
}

pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if (c & 1) != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        t
    });
    let mut c = 0xffff_ffffu32;
    for &b in data {
        c = table[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    c ^ 0xffff_ffffu32
}

#[inline]
fn span_fits(offset: usize, bytes: usize, total: usize) -> bool {
    offset <= total && bytes <= total - offset
}

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn prefix_max_key(prefix: &str) -> u32 {
    let key = pack_code(prefix);
    if key == 0 {
        return 0;
    }
    let rem = 4 - prefix.len();
    key + ((1u32 << (rem * 5)) - 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookupMatch<'a> {
    pub text: &'a str,
    pub code_key: u32,
    pub freq: u16,
    pub flags: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReverseCode {
    pub short_code: String,
    pub full_code: String,
}

#[derive(Clone, Copy)]
struct WbEntryRaw {
    code_key: u32,
    text_off: u32,
    freq: u16,
    text_len: u8,
    flags: u8,
}

#[derive(Clone, Copy)]
struct WbRevEntryRaw {
    text_off: u32,
    short_code: u32,
    full_code: u32,
    text_len: u8,
}

#[derive(Default)]
pub struct WubiDict {
    backing: Option<Mapping>,
    valid: bool,

    entries_off: usize,
    entry_count: u32,
    str_pool_off: usize,
    str_pool_bytes: u32,

    rev_off: usize,
    rev_count: u32,

    s2t_chars_off: usize,
    s2t_char_count: u32,
    t2s_chars_off: usize,
    t2s_char_count: u32,
    s2t_phrases_off: usize,
    s2t_phrase_count: u32,
    t2s_phrases_off: usize,
    t2s_phrase_count: u32,
    s2t_max_phrase_bytes: u32,
    t2s_max_phrase_bytes: u32,
    conv_pool_off: usize,
    conv_pool_bytes: u32,
}

impl WubiDict {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }

    pub fn open_file(&mut self, path: impl AsRef<Path>, offset: i64, length: i64) -> bool {
        self.close();
        let path = path.as_ref();
        if path.as_os_str().is_empty() || offset < 0 || length < 0 {
            return false;
        }
        let Some(mapping) = Mapping::open_file(path, offset, length) else {
            return false;
        };
        if self.parse_mapped(mapping.as_slice()).is_none() {
            self.close();
            return false;
        }
        self.backing = Some(mapping);
        self.valid = true;
        true
    }

    pub fn open_buffer(&mut self, bytes: Vec<u8>) -> bool {
        self.close();
        if bytes.len() < HEADER_SIZE {
            return false;
        }
        let mapping = Mapping::Owned(bytes);
        if self.parse_mapped(mapping.as_slice()).is_none() {
            self.close();
            return false;
        }
        self.backing = Some(mapping);
        self.valid = true;
        true
    }

    pub fn valid(&self) -> bool {
        self.valid
    }

    pub fn entry_count(&self) -> u32 {
        self.entry_count
    }

    pub fn rev_count(&self) -> u32 {
        self.rev_count
    }

    fn data(&self) -> &[u8] {
        self.backing.as_ref().map_or(&[], Mapping::as_slice)
    }

    pub fn verify_checksum(&self) -> bool {
        if !self.valid {
            return false;
        }
        let data = self.data();
        if data.len() < HEADER_SIZE {
            return false;
        }
        let expected_crc = read_u32_le(data, 16);
        crc32(&data[HEADER_SIZE..]) == expected_crc
    }

    fn parse_mapped(&mut self, base: &[u8]) -> Option<()> {
        let size = base.len();
        if size < HEADER_SIZE {
            return None;
        }
        if &base[0..4] != b"SBWB" {
            return None;
        }
        let version = read_u32_le(base, 4);
        let file_size = read_u32_le(base, 12) as usize;
        let expected_crc = read_u32_le(base, 16);
        let section_count = read_u32_le(base, 20);
        if version != 1 || file_size != size || section_count == 0 || section_count > 16 {
            return None;
        }
        if crc32(&base[HEADER_SIZE..]) != expected_crc {
            return None;
        }
        let dir_bytes = (section_count as usize).checked_mul(SECTION_DESC_SIZE)?;
        if !span_fits(HEADER_SIZE, dir_bytes, size) {
            return None;
        }

        let find_section = |tag: &[u8; 4]| -> Option<(usize, usize)> {
            for i in 0..section_count as usize {
                let off = HEADER_SIZE + i * SECTION_DESC_SIZE;
                if &base[off..off + 4] == tag {
                    let sec_off = read_u32_le(base, off + 4) as usize;
                    let sec_size = read_u32_le(base, off + 8) as usize;
                    if (sec_off % 8) != 0 || !span_fits(sec_off, sec_size, size) {
                        return None;
                    }
                    return Some((sec_off, sec_size));
                }
            }
            None
        };

        // 1. ENTR (required)
        let (entr_off, entr_size) = find_section(b"ENTR")?;
        if entr_size < ENTRY_HEADER_SIZE {
            return None;
        }
        {
            let entry_count = read_u32_le(base, entr_off);
            let str_pool_bytes = read_u32_le(base, entr_off + 4);
            let mut off = ENTRY_HEADER_SIZE;
            let ent_bytes = (entry_count as usize).checked_mul(WB_ENTRY_SIZE)?;
            if !span_fits(off, ent_bytes, entr_size) {
                return None;
            }
            let entries_abs = entr_off + off;
            off += ent_bytes;
            if !span_fits(off, str_pool_bytes as usize, entr_size) {
                return None;
            }
            let str_pool_abs = entr_off + off;

            let mut prev_key = 0u32;
            for i in 0..entry_count as usize {
                let eo = entries_abs + i * WB_ENTRY_SIZE;
                let code_key = read_u32_le(base, eo);
                let text_off = read_u32_le(base, eo + 4) as usize;
                let text_len = base[eo + 10] as usize;
                if code_key < prev_key {
                    return None;
                }
                prev_key = code_key;
                if !span_fits(text_off, text_len, str_pool_bytes as usize) {
                    return None;
                }
            }

            self.entries_off = entries_abs;
            self.entry_count = entry_count;
            self.str_pool_off = str_pool_abs;
            self.str_pool_bytes = str_pool_bytes;
        }

        // 2. REVX (optional, recommended)
        if let Some((rev_sec_off, rev_sec_size)) = find_section(b"REVX") {
            if rev_sec_size >= REV_HEADER_SIZE {
                let count = read_u32_le(base, rev_sec_off);
                let rev_bytes = (count as usize).checked_mul(WB_REV_ENTRY_SIZE)?;
                if !span_fits(REV_HEADER_SIZE, rev_bytes, rev_sec_size) {
                    return None;
                }
                let rev_abs = rev_sec_off + REV_HEADER_SIZE;
                for i in 0..count as usize {
                    let ro = rev_abs + i * WB_REV_ENTRY_SIZE;
                    let text_off = read_u32_le(base, ro) as usize;
                    let text_len = base[ro + 12] as usize;
                    if !span_fits(text_off, text_len, self.str_pool_bytes as usize) {
                        return None;
                    }
                }
                self.rev_off = rev_abs;
                self.rev_count = count;
            }
        }

        // 3. CONV (optional OpenCC s2t/t2s)
        if let Some((conv_sec_off, conv_sec_size)) = find_section(b"CONV") {
            if conv_sec_size >= CONV_HEADER_SIZE {
                let s2t_char_count = read_u32_le(base, conv_sec_off);
                let s2t_phrase_count = read_u32_le(base, conv_sec_off + 4);
                let t2s_char_count = read_u32_le(base, conv_sec_off + 8);
                let t2s_phrase_count = read_u32_le(base, conv_sec_off + 12);
                let s2t_max_phrase_bytes = read_u32_le(base, conv_sec_off + 16);
                let t2s_max_phrase_bytes = read_u32_le(base, conv_sec_off + 20);
                let conv_pool_bytes = read_u32_le(base, conv_sec_off + 24);

                let mut off = CONV_HEADER_SIZE;
                let s2t_c_bytes = (s2t_char_count as usize).checked_mul(CONV_CHAR_SIZE)?;
                let t2s_c_bytes = (t2s_char_count as usize).checked_mul(CONV_CHAR_SIZE)?;
                let s2t_p_bytes = (s2t_phrase_count as usize).checked_mul(CONV_PHRASE_SIZE)?;
                let t2s_p_bytes = (t2s_phrase_count as usize).checked_mul(CONV_PHRASE_SIZE)?;

                if !span_fits(off, s2t_c_bytes, conv_sec_size) {
                    return None;
                }
                let s2t_chars_off = conv_sec_off + off;
                off += s2t_c_bytes;

                if !span_fits(off, t2s_c_bytes, conv_sec_size) {
                    return None;
                }
                let t2s_chars_off = conv_sec_off + off;
                off += t2s_c_bytes;

                if !span_fits(off, s2t_p_bytes, conv_sec_size) {
                    return None;
                }
                let s2t_phrases_off = conv_sec_off + off;
                off += s2t_p_bytes;

                if !span_fits(off, t2s_p_bytes, conv_sec_size) {
                    return None;
                }
                let t2s_phrases_off = conv_sec_off + off;
                off += t2s_p_bytes;

                if !span_fits(off, conv_pool_bytes as usize, conv_sec_size) {
                    return None;
                }
                let conv_pool_off = conv_sec_off + off;

                self.s2t_chars_off = s2t_chars_off;
                self.s2t_char_count = s2t_char_count;
                self.t2s_chars_off = t2s_chars_off;
                self.t2s_char_count = t2s_char_count;
                self.s2t_phrases_off = s2t_phrases_off;
                self.s2t_phrase_count = s2t_phrase_count;
                self.t2s_phrases_off = t2s_phrases_off;
                self.t2s_phrase_count = t2s_phrase_count;
                self.s2t_max_phrase_bytes = s2t_max_phrase_bytes;
                self.t2s_max_phrase_bytes = t2s_max_phrase_bytes;
                self.conv_pool_off = conv_pool_off;
                self.conv_pool_bytes = conv_pool_bytes;
            }
        }

        Some(())
    }

    #[inline]
    fn entry_at(&self, idx: u32) -> WbEntryRaw {
        let data = self.data();
        let eo = self.entries_off + (idx as usize) * WB_ENTRY_SIZE;
        WbEntryRaw {
            code_key: read_u32_le(data, eo),
            text_off: read_u32_le(data, eo + 4),
            freq: read_u16_le(data, eo + 8),
            text_len: data[eo + 10],
            flags: data[eo + 11],
        }
    }

    #[inline]
    fn rev_at(&self, idx: u32) -> WbRevEntryRaw {
        let data = self.data();
        let ro = self.rev_off + (idx as usize) * WB_REV_ENTRY_SIZE;
        WbRevEntryRaw {
            text_off: read_u32_le(data, ro),
            short_code: read_u32_le(data, ro + 4),
            full_code: read_u32_le(data, ro + 8),
            text_len: data[ro + 12],
        }
    }

    #[inline]
    fn pool_str(&self, text_off: u32, text_len: u8) -> &str {
        let data = self.data();
        let start = self.str_pool_off + text_off as usize;
        let end = start + text_len as usize;
        std::str::from_utf8(&data[start..end]).unwrap_or("")
    }

    fn code_key_range(&self, lo_key: u32, hi_key: u32) -> (u32, u32) {
        if !self.valid || self.entry_count == 0 || lo_key > hi_key {
            return (0, 0);
        }
        // lower_bound for lo_key
        let mut lo = 0u32;
        let mut hi = self.entry_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.entry_at(mid).code_key < lo_key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let it_lo = lo;
        // upper_bound for hi_key starting at it_lo
        let mut lo2 = it_lo;
        let mut hi2 = self.entry_count;
        while lo2 < hi2 {
            let mid = lo2 + (hi2 - lo2) / 2;
            if self.entry_at(mid).code_key <= hi_key {
                lo2 = mid + 1;
            } else {
                hi2 = mid;
            }
        }
        (it_lo, lo2)
    }

    /// Exact matches for a 1..4 char `'a'..='y'` Wubi code, preserving table priority order.
    pub fn lookup_exact(&self, code: &str, max_results: usize) -> Vec<LookupMatch<'_>> {
        let mut out = Vec::new();
        if !self.valid || max_results == 0 {
            return out;
        }
        let key = pack_code(code);
        if key == 0 {
            return out;
        }
        let (lo, hi) = self.code_key_range(key, key);
        let n = ((hi - lo) as usize).min(max_results);
        out.reserve(n);
        for i in lo..lo + n as u32 {
            let e = self.entry_at(i);
            out.push(LookupMatch {
                text: self.pool_str(e.text_off, e.text_len),
                code_key: e.code_key,
                freq: e.freq,
                flags: e.flags,
            });
        }
        out
    }

    /// Count of exact matches for a 1..4 char `'a'..='y'` Wubi code (`O(log N)`).
    pub fn exact_count(&self, code: &str) -> usize {
        if !self.valid {
            return 0;
        }
        let key = pack_code(code);
        if key == 0 {
            return 0;
        }
        let (lo, hi) = self.code_key_range(key, key);
        (hi - lo) as usize
    }

    /// Prefix completions for a 1..3 char `'a'..='y'` prefix (entries strictly longer than prefix),
    /// sorted by frequency descending, then shorter code, then table order.
    pub fn lookup_prefix(&self, prefix: &str, max_results: usize) -> Vec<LookupMatch<'_>> {
        let mut out = Vec::new();
        if !self.valid
            || max_results == 0
            || prefix.is_empty()
            || prefix.len() >= 4
            || !is_valid_wubi_code(prefix)
        {
            return out;
        }
        let exact_key = pack_code(prefix);
        let max_key = prefix_max_key(prefix);
        if exact_key == 0 || exact_key >= max_key {
            return out;
        }
        let (lo, hi) = self.code_key_range(exact_key + 1, max_key);
        if lo >= hi {
            return out;
        }

        let mut pool: Vec<(u32, u16, u8)> = Vec::with_capacity((hi - lo) as usize);
        for i in lo..hi {
            let e = self.entry_at(i);
            pool.push((i, e.freq, code_length(e.code_key)));
        }
        pool.sort_unstable_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        });

        let cap = pool.len().min(max_results);
        out.reserve(cap);
        let mut seen_text: HashSet<&str> = HashSet::with_capacity(cap);
        for (idx, _, _) in pool {
            let e = self.entry_at(idx);
            let text = self.pool_str(e.text_off, e.text_len);
            if !seen_text.insert(text) {
                continue;
            }
            out.push(LookupMatch {
                text,
                code_key: e.code_key,
                freq: e.freq,
                flags: e.flags,
            });
            if out.len() >= max_results {
                break;
            }
        }
        out
    }

    /// Wildcard lookup for a 1..4 char `'a'..='z'` pattern containing `'z'`.
    pub fn lookup_wildcard(&self, pattern: &str, max_results: usize) -> Vec<LookupMatch<'_>> {
        let mut out = Vec::new();
        if !self.valid || max_results == 0 || !is_valid_wubi_pattern(pattern) {
            return out;
        }
        let pbytes = pattern.as_bytes();
        let mut fixed_prefix = 0usize;
        while fixed_prefix < pbytes.len() && pbytes[fixed_prefix] != b'z' {
            fixed_prefix += 1;
        }

        let (scan_lo, scan_hi) = if fixed_prefix > 0 {
            let pfx = &pattern[..fixed_prefix];
            let lo_key = pack_code(pfx);
            let hi_key = prefix_max_key(pfx);
            self.code_key_range(lo_key, hi_key)
        } else {
            (0, self.entry_count)
        };
        if scan_lo >= scan_hi {
            return out;
        }

        let mut fixed_mask = 0u32;
        let mut fixed_val = 0u32;
        let mut wild_masks = [0u32; 4];
        let mut wild_count = 0usize;
        let pat_len = pbytes.len();
        for (i, &b) in pbytes.iter().enumerate() {
            let shift = ((3 - i) * 5) as u32;
            let slot_mask = 0x1fu32 << shift;
            if b == b'z' {
                wild_masks[wild_count] = slot_mask;
                wild_count += 1;
            } else {
                fixed_mask |= slot_mask;
                fixed_val |= ((b - b'a' + 1) as u32) << shift;
            }
        }
        let mut after_mask = 0u32;
        for i in pat_len..4 {
            after_mask |= 0x1fu32 << (((3 - i) * 5) as u32);
        }

        let mut exact_matches: Vec<(u32, u16, u8)> = Vec::new();
        let mut longer_matches: Vec<(u32, u16, u8)> = Vec::new();
        for i in scan_lo..scan_hi {
            let e = self.entry_at(i);
            let k = e.code_key;
            if (k & fixed_mask) != fixed_val {
                continue;
            }
            let mut wild_ok = true;
            for &wm in &wild_masks[..wild_count] {
                if (k & wm) == 0 {
                    wild_ok = false;
                    break;
                }
            }
            if !wild_ok {
                continue;
            }
            if (k & after_mask) == 0 {
                exact_matches.push((i, e.freq, pat_len as u8));
            } else if pat_len < 4 {
                longer_matches.push((i, e.freq, code_length(k)));
            }
        }

        let cmp = |a: &(u32, u16, u8), b: &(u32, u16, u8)| {
            b.1.cmp(&a.1)
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        };
        exact_matches.sort_unstable_by(cmp);
        let cap = max_results.min(exact_matches.len() + longer_matches.len());
        out.reserve(cap);
        let mut seen_text: HashSet<&str> = HashSet::with_capacity(cap);
        for (idx, _, _) in exact_matches {
            let e = self.entry_at(idx);
            let text = self.pool_str(e.text_off, e.text_len);
            if !seen_text.insert(text) {
                continue;
            }
            out.push(LookupMatch {
                text,
                code_key: e.code_key,
                freq: e.freq,
                flags: e.flags,
            });
            if out.len() >= max_results {
                break;
            }
        }
        if out.len() < max_results && !longer_matches.is_empty() {
            longer_matches.sort_unstable_by(cmp);
            for (idx, _, _) in longer_matches {
                let e = self.entry_at(idx);
                let text = self.pool_str(e.text_off, e.text_len);
                if !seen_text.insert(text) {
                    continue;
                }
                out.push(LookupMatch {
                    text,
                    code_key: e.code_key,
                    freq: e.freq,
                    flags: e.flags,
                });
                if out.len() >= max_results {
                    break;
                }
            }
        }
        out
    }

    /// `O(log N)` reverse lookup from UTF-8 text -> shortest & fullest Wubi 86 codes.
    pub fn lookup_reverse(&self, text: &str) -> Option<ReverseCode> {
        if !self.valid || self.rev_count == 0 || text.is_empty() {
            return None;
        }
        let mut lo = 0u32;
        let mut hi = self.rev_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let r = self.rev_at(mid);
            let cur = self.pool_str(r.text_off, r.text_len);
            if cur.as_bytes() < text.as_bytes() {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < self.rev_count {
            let r = self.rev_at(lo);
            if self.pool_str(r.text_off, r.text_len) == text {
                return Some(ReverseCode {
                    short_code: unpack_code(r.short_code),
                    full_code: unpack_code(r.full_code),
                });
            }
        }
        None
    }

    /// Standard Wubi 86 phrase auto-encoder from single-char full codes:
    /// 1 char: `fullCode`; 2 chars: `AaAbBaBb`; 3 chars: `AaBaCaCb`; 4+ chars: `AaBaCaZa`.
    pub fn encode_phrase(&self, utf8_text: &str) -> String {
        if !self.valid || utf8_text.is_empty() {
            return String::new();
        }
        let cps: Vec<char> = utf8_text.chars().collect();
        if cps.is_empty() {
            return String::new();
        }
        if cps.len() == 1 {
            return self
                .lookup_reverse(utf8_text)
                .map(|r| r.full_code)
                .unwrap_or_default();
        }
        let char_full = |cp: char| -> String {
            let mut buf = [0u8; 4];
            let s = cp.encode_utf8(&mut buf);
            self.lookup_reverse(s)
                .map(|r| r.full_code)
                .unwrap_or_default()
        };
        if cps.len() == 2 {
            let c0 = char_full(cps[0]);
            let c1 = char_full(cps[1]);
            if c0.len() < 2 || c1.len() < 2 {
                return String::new();
            }
            return format!("{}{}", &c0[..2], &c1[..2]);
        }
        if cps.len() == 3 {
            let c0 = char_full(cps[0]);
            let c1 = char_full(cps[1]);
            let c2 = char_full(cps[2]);
            if c0.is_empty() || c1.is_empty() || c2.len() < 2 {
                return String::new();
            }
            let mut code = String::with_capacity(4);
            code.push(c0.as_bytes()[0] as char);
            code.push(c1.as_bytes()[0] as char);
            code.push_str(&c2[..2]);
            return code;
        }
        let c0 = char_full(cps[0]);
        let c1 = char_full(cps[1]);
        let c2 = char_full(cps[2]);
        let c_last = char_full(*cps.last().unwrap());
        if c0.is_empty() || c1.is_empty() || c2.is_empty() || c_last.is_empty() {
            return String::new();
        }
        let mut code = String::with_capacity(4);
        code.push(c0.as_bytes()[0] as char);
        code.push(c1.as_bytes()[0] as char);
        code.push(c2.as_bytes()[0] as char);
        code.push(c_last.as_bytes()[0] as char);
        code
    }

    fn convert_opencc(
        &self,
        s: &str,
        chars_off: usize,
        char_count: u32,
        phrases_off: usize,
        phrase_count: u32,
        max_phrase_bytes: u32,
    ) -> String {
        if !self.valid || s.is_empty() || (char_count == 0 && phrase_count == 0) {
            return s.to_owned();
        }
        let data = self.data();
        let pool_bytes = self.conv_pool_bytes as usize;
        let pool_base = self.conv_pool_off;

        let find_phrase = |key: &str| -> Option<&str> {
            if phrase_count == 0 {
                return None;
            }
            let mut lo = 0u32;
            let mut hi = phrase_count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let po = phrases_off + (mid as usize) * CONV_PHRASE_SIZE;
                let key_off = read_u32_le(data, po) as usize;
                let key_len = read_u16_le(data, po + 8) as usize;
                if !span_fits(key_off, key_len, pool_bytes) {
                    return None;
                }
                let k = &data[pool_base + key_off..pool_base + key_off + key_len];
                if k < key.as_bytes() {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo < phrase_count {
                let po = phrases_off + (lo as usize) * CONV_PHRASE_SIZE;
                let key_off = read_u32_le(data, po) as usize;
                let val_off = read_u32_le(data, po + 4) as usize;
                let key_len = read_u16_le(data, po + 8) as usize;
                let val_len = read_u16_le(data, po + 10) as usize;
                if span_fits(key_off, key_len, pool_bytes)
                    && span_fits(val_off, val_len, pool_bytes)
                    && &data[pool_base + key_off..pool_base + key_off + key_len] == key.as_bytes()
                {
                    return std::str::from_utf8(&data[pool_base + val_off..pool_base + val_off + val_len]).ok();
                }
            }
            None
        };

        let find_char = |cp: char| -> char {
            if char_count == 0 {
                return cp;
            }
            let target = cp as u32;
            let mut lo = 0u32;
            let mut hi = char_count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let co = chars_off + (mid as usize) * CONV_CHAR_SIZE;
                let src = read_u32_le(data, co);
                if src < target {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo < char_count {
                let co = chars_off + (lo as usize) * CONV_CHAR_SIZE;
                if read_u32_le(data, co) == target {
                    let dst = read_u32_le(data, co + 4);
                    return char::from_u32(dst).unwrap_or(cp);
                }
            }
            cp
        };

        let mut out = String::with_capacity(s.len());
        let mut pos = 0usize;
        while pos < s.len() {
            let mut matched = false;
            if phrase_count > 0 && max_phrase_bytes > 0 {
                let limit = s.len().min(pos.saturating_add(max_phrase_bytes as usize));
                let mut ends = Vec::new();
                for (rel, ch) in s[pos..].char_indices() {
                    let end = pos + rel + ch.len_utf8();
                    if end > limit {
                        break;
                    }
                    ends.push(end);
                }
                for &end in ends.iter().rev() {
                    if let Some(rep) = find_phrase(&s[pos..end]) {
                        out.push_str(rep);
                        pos = end;
                        matched = true;
                        break;
                    }
                }
            }
            if !matched {
                let ch = s[pos..].chars().next().unwrap();
                out.push(find_char(ch));
                pos += ch.len_utf8();
            }
        }
        out
    }

    pub fn to_traditional(&self, s: &str) -> String {
        self.convert_opencc(
            s,
            self.s2t_chars_off,
            self.s2t_char_count,
            self.s2t_phrases_off,
            self.s2t_phrase_count,
            self.s2t_max_phrase_bytes,
        )
    }

    pub fn to_simplified(&self, s: &str) -> String {
        self.convert_opencc(
            s,
            self.t2s_chars_off,
            self.t2s_char_count,
            self.t2s_phrases_off,
            self.t2s_phrase_count,
            self.t2s_max_phrase_bytes,
        )
    }
}
