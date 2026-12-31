//! Zero-copy memory-mapped binary Wubi 86 lexicon reader (`wb86.dict`, `SBWB` v1).

use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

use sebtype_core::mmap::MappedFile;
use sebtype_core::opencc::{ConvTable, CONV_HEADER_SIZE};

pub const FLAG_SINGLE_CHAR: u8 = 1 << 0;
pub const FLAG_PHRASE: u8 = 1 << 1;
pub const FLAG_SYMBOL: u8 = 1 << 2;

const HEADER_SIZE: usize = 24;
const SECTION_DESC_SIZE: usize = 16;
const ENTRY_HEADER_SIZE: usize = 16;
const WB_ENTRY_SIZE: usize = 12;
const REV_HEADER_SIZE: usize = 16;
const WB_REV_ENTRY_SIZE: usize = 16;

/// Returns `true` if `cp` is a CJK Unified Ideograph supported by Wubi 86.
pub fn is_han(cp: char) -> bool {
    let c = cp as u32;
    (0x3400..=0x4dbf).contains(&c)
        || (0x4e00..=0x9fff).contains(&c)
        || (0xf900..=0xfaff).contains(&c)
        || (0x20000..=0x3134f).contains(&c)
}

/// Returns `true` if `s` is non-empty and every character satisfies [`is_han`].
pub fn is_all_han(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_han)
}

/// Returns `true` if `code` is a valid 1..=4 letter Wubi 86 root code (`'a'..='y'`).
pub fn is_valid_wubi_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    (1..=4).contains(&bytes.len()) && bytes.iter().all(|b| (b'a'..=b'y').contains(b))
}

/// Returns `true` if `pattern` is a valid 1..=4 letter Wubi 86 pattern (`'a'..='z'`, where `'z'` is wildcard).
pub fn is_valid_wubi_pattern(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    (1..=4).contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_lowercase)
}

/// Packs a 1..=4 char `'a'..='y'` Wubi 86 code into 20 bits preserving ASCII sort order.
/// Returns `0` if `code` is invalid.
pub fn pack_code(code: &str) -> u32 {
    if !is_valid_wubi_code(code) {
        return 0;
    }
    code.bytes().enumerate().fold(0u32, |key, (i, b)| {
        key | (((b - b'a' + 1) as u32) << ((3 - i) * 5))
    })
}

/// Returns the character length (`0..=4`) of a packed 20-bit Wubi key.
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

/// Unpacks a 20-bit Wubi code key back to its lowercase `'a'..='y'` ASCII representation.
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

/// Computes IEEE 802.3 CRC-32 over `data`.
pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        std::array::from_fn(|i| {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if (c & 1) != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            c
        })
    });
    let crc = data.iter().fold(0xffff_ffffu32, |c, &b| {
        table[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8)
    });
    crc ^ 0xffff_ffffu32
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

/// Binary-search partition point over an index range `start..end`, returning the first index
/// for which `pred` returns `false`.
#[inline]
fn partition_point_u32(mut lo: u32, mut hi: u32, mut pred: impl FnMut(u32) -> bool) -> u32 {
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if pred(mid) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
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

/// Memory-mapped binary Wubi 86 dictionary (`SBWB` v1 format).
#[derive(Default)]
pub struct WubiDict {
    backing: Option<MappedFile>,
    valid: bool,

    entries_off: usize,
    entry_count: u32,
    str_pool_off: usize,
    str_pool_bytes: u32,

    rev_off: usize,
    rev_count: u32,

    conv: ConvTable,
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
        // SAFETY: `wb86.dict` and read-only APK/container assets are immutable while mapped.
        let Some(mapping) = (unsafe { MappedFile::open_region(path, offset, length) }) else {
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
        let mapping = MappedFile::from_vec(bytes);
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
        self.backing.as_ref().map_or(&[], MappedFile::as_slice)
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
        if size < HEADER_SIZE || &base[0..4] != b"SBWB" {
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
                    if !sec_off.is_multiple_of(8) || !span_fits(sec_off, sec_size, size) {
                        return None;
                    }
                    return Some((sec_off, sec_size));
                }
            }
            None
        };

        // 1. ENTR (required): sorted Wubi entries and UTF-8 string pool.
        let (entr_off, entr_size) = find_section(b"ENTR")?;
        if entr_size < ENTRY_HEADER_SIZE {
            return None;
        }
        let entry_count = read_u32_le(base, entr_off);
        let str_pool_bytes = read_u32_le(base, entr_off + 4);
        let ent_bytes = (entry_count as usize).checked_mul(WB_ENTRY_SIZE)?;
        if !span_fits(ENTRY_HEADER_SIZE, ent_bytes, entr_size) {
            return None;
        }
        let entries_abs = entr_off + ENTRY_HEADER_SIZE;
        let pool_rel = ENTRY_HEADER_SIZE + ent_bytes;
        if !span_fits(pool_rel, str_pool_bytes as usize, entr_size) {
            return None;
        }
        let str_pool_abs = entr_off + pool_rel;

        let mut prev_key = 0u32;
        for i in 0..entry_count as usize {
            let eo = entries_abs + i * WB_ENTRY_SIZE;
            let code_key = read_u32_le(base, eo);
            let text_off = read_u32_le(base, eo + 4) as usize;
            let text_len = base[eo + 10] as usize;
            if code_key < prev_key || !span_fits(text_off, text_len, str_pool_bytes as usize) {
                return None;
            }
            prev_key = code_key;
        }

        self.entries_off = entries_abs;
        self.entry_count = entry_count;
        self.str_pool_off = str_pool_abs;
        self.str_pool_bytes = str_pool_bytes;

        // 2. REVX (optional): reverse text -> short/full code table.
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

        // 3. CONV (optional): embedded OpenCC S<->T conversion table.
        if let Some((conv_sec_off, conv_sec_size)) = find_section(b"CONV") {
            if conv_sec_size >= CONV_HEADER_SIZE {
                self.conv = ConvTable::parse(base, conv_sec_off, conv_sec_size)?;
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
        let it_lo = partition_point_u32(0, self.entry_count, |mid| {
            self.entry_at(mid).code_key < lo_key
        });
        let it_hi = partition_point_u32(it_lo, self.entry_count, |mid| {
            self.entry_at(mid).code_key <= hi_key
        });
        (it_lo, it_hi)
    }

    fn push_dedup_matches<'a>(
        &'a self,
        indices: impl IntoIterator<Item = u32>,
        max_results: usize,
        seen_text: &mut HashSet<&'a str>,
        out: &mut Vec<LookupMatch<'a>>,
    ) {
        for idx in indices {
            if out.len() >= max_results {
                break;
            }
            let e = self.entry_at(idx);
            let text = self.pool_str(e.text_off, e.text_len);
            if seen_text.insert(text) {
                out.push(LookupMatch {
                    text,
                    code_key: e.code_key,
                    freq: e.freq,
                    flags: e.flags,
                });
            }
        }
    }

    /// Exact matches for a 1..=4 char `'a'..='y'` Wubi code, preserving table priority order.
    pub fn lookup_exact(&self, code: &str, max_results: usize) -> Vec<LookupMatch<'_>> {
        if !self.valid || max_results == 0 {
            return Vec::new();
        }
        let key = pack_code(code);
        if key == 0 {
            return Vec::new();
        }
        let (lo, hi) = self.code_key_range(key, key);
        let n = ((hi - lo) as usize).min(max_results);
        (lo..lo + n as u32)
            .map(|i| {
                let e = self.entry_at(i);
                LookupMatch {
                    text: self.pool_str(e.text_off, e.text_len),
                    code_key: e.code_key,
                    freq: e.freq,
                    flags: e.flags,
                }
            })
            .collect()
    }

    /// Count of exact matches for a 1..=4 char `'a'..='y'` Wubi code (`O(log N)`).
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

    /// Prefix completions for a 1..=3 char `'a'..='y'` prefix (entries strictly longer than prefix),
    /// sorted by frequency descending, then shorter code, then table order.
    pub fn lookup_prefix(&self, prefix: &str, max_results: usize) -> Vec<LookupMatch<'_>> {
        if !self.valid
            || max_results == 0
            || prefix.is_empty()
            || prefix.len() >= 4
            || !is_valid_wubi_code(prefix)
        {
            return Vec::new();
        }
        let exact_key = pack_code(prefix);
        let max_key = prefix_max_key(prefix);
        if exact_key == 0 || exact_key >= max_key {
            return Vec::new();
        }
        let (lo, hi) = self.code_key_range(exact_key + 1, max_key);
        if lo >= hi {
            return Vec::new();
        }

        let mut pool: Vec<(u32, u16, u8)> = (lo..hi)
            .map(|i| {
                let e = self.entry_at(i);
                (i, e.freq, code_length(e.code_key))
            })
            .collect();
        let cmp = |a: &(u32, u16, u8), b: &(u32, u16, u8)| {
            b.1.cmp(&a.1)
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        };

        let cap = pool.len().min(max_results);
        let mut out = Vec::with_capacity(cap);
        let mut seen_text = HashSet::with_capacity(cap);

        // Incremental partial selection: partition only the next top-K slice needed to fill
        // `max_results` unique entries. Because `cmp` is a total order (`a.0` is unique),
        // the result matches a full sort of `pool` exactly while avoiding O(N log N) work.
        let mut offset = 0usize;
        let mut batch = max_results.saturating_mul(2).max(32);
        while out.len() < max_results && offset < pool.len() {
            let rem = &mut pool[offset..];
            let take = batch.min(rem.len());
            if take < rem.len() {
                rem.select_nth_unstable_by(take - 1, cmp);
            }
            rem[..take].sort_unstable_by(cmp);
            self.push_dedup_matches(
                rem[..take].iter().map(|&(idx, _, _)| idx),
                max_results,
                &mut seen_text,
                &mut out,
            );
            offset += take;
            batch = batch.saturating_mul(2);
        }
        out
    }

    /// Wildcard lookup for a 1..=4 char `'a'..='z'` pattern containing `'z'`.
    pub fn lookup_wildcard(&self, pattern: &str, max_results: usize) -> Vec<LookupMatch<'_>> {
        if !self.valid || max_results == 0 || !is_valid_wubi_pattern(pattern) {
            return Vec::new();
        }
        let pbytes = pattern.as_bytes();
        let fixed_prefix = pbytes.iter().take_while(|&&b| b != b'z').count();

        let (scan_lo, scan_hi) = if fixed_prefix > 0 {
            let pfx = &pattern[..fixed_prefix];
            self.code_key_range(pack_code(pfx), prefix_max_key(pfx))
        } else {
            (0, self.entry_count)
        };
        if scan_lo >= scan_hi {
            return Vec::new();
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
        let after_mask = (pat_len..4).fold(0u32, |m, i| m | (0x1fu32 << (((3 - i) * 5) as u32)));
        let active_wild = &wild_masks[..wild_count];

        let mut exact_matches: Vec<(u32, u16, u8, bool)> = Vec::new();
        let mut longer_matches: Vec<(u32, u16, u8, bool)> = Vec::new();
        for i in scan_lo..scan_hi {
            let e = self.entry_at(i);
            let k = e.code_key;
            if (k & fixed_mask) != fixed_val || active_wild.iter().any(|&wm| (k & wm) == 0) {
                continue;
            }
            let is_single = (e.flags & FLAG_SINGLE_CHAR) != 0;
            if (k & after_mask) == 0 {
                exact_matches.push((i, e.freq, pat_len as u8, is_single));
            } else if pat_len < 4 {
                longer_matches.push((i, e.freq, code_length(k), is_single));
            }
        }

        let cmp = |a: &(u32, u16, u8, bool), b: &(u32, u16, u8, bool)| {
            b.1.cmp(&a.1)
                .then_with(|| b.3.cmp(&a.3))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        };
        exact_matches.sort_unstable_by(cmp);
        let cap = max_results.min(exact_matches.len() + longer_matches.len());
        let mut out = Vec::with_capacity(cap);
        let mut seen_text = HashSet::with_capacity(cap);
        self.push_dedup_matches(
            exact_matches.iter().map(|&(idx, _, _, _)| idx),
            max_results,
            &mut seen_text,
            &mut out,
        );
        if out.len() < max_results && !longer_matches.is_empty() {
            longer_matches.sort_unstable_by(cmp);
            self.push_dedup_matches(
                longer_matches.iter().map(|&(idx, _, _, _)| idx),
                max_results,
                &mut seen_text,
                &mut out,
            );
        }
        out
    }

    /// `O(log N)` reverse lookup from UTF-8 text to shortest and fullest Wubi 86 codes.
    pub fn lookup_reverse(&self, text: &str) -> Option<ReverseCode> {
        if !self.valid || self.rev_count == 0 || text.is_empty() {
            return None;
        }
        let target = text.as_bytes();
        let lo = partition_point_u32(0, self.rev_count, |mid| {
            let r = self.rev_at(mid);
            self.pool_str(r.text_off, r.text_len).as_bytes() < target
        });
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
    /// - 1 char: `full_code`
    /// - 2 chars: `AaAbBaBb`
    /// - 3 chars: `AaBaCaCb`
    /// - 4+ chars: `AaBaCaZa`
    pub fn encode_phrase(&self, utf8_text: &str) -> String {
        if !self.valid || utf8_text.is_empty() {
            return String::new();
        }
        let cps: Vec<char> = utf8_text.chars().collect();
        let char_full = |cp: char| -> Option<String> {
            let mut buf = [0u8; 4];
            self.lookup_reverse(cp.encode_utf8(&mut buf))
                .map(|r| r.full_code)
                .filter(|c| !c.is_empty())
        };
        match cps.as_slice() {
            [] => String::new(),
            [_] => self
                .lookup_reverse(utf8_text)
                .map(|r| r.full_code)
                .unwrap_or_default(),
            [c0, c1] => {
                let (Some(k0), Some(k1)) = (char_full(*c0), char_full(*c1)) else {
                    return String::new();
                };
                if k0.len() < 2 || k1.len() < 2 {
                    return String::new();
                }
                format!("{}{}", &k0[..2], &k1[..2])
            }
            [c0, c1, c2] => {
                let (Some(k0), Some(k1), Some(k2)) =
                    (char_full(*c0), char_full(*c1), char_full(*c2))
                else {
                    return String::new();
                };
                if k2.len() < 2 {
                    return String::new();
                }
                format!("{}{}{}", &k0[..1], &k1[..1], &k2[..2])
            }
            [c0, c1, c2, .., c_last] => {
                let (Some(k0), Some(k1), Some(k2), Some(kl)) = (
                    char_full(*c0),
                    char_full(*c1),
                    char_full(*c2),
                    char_full(*c_last),
                ) else {
                    return String::new();
                };
                format!("{}{}{}{}", &k0[..1], &k1[..1], &k2[..1], &kl[..1])
            }
        }
    }

    pub fn to_traditional(&self, s: &str) -> String {
        if !self.valid {
            return s.to_owned();
        }
        self.conv.to_traditional(self.data(), s)
    }

    pub fn to_simplified(&self, s: &str) -> String {
        if !self.valid {
            return s.to_owned();
        }
        self.conv.to_simplified(self.data(), s)
    }
}
