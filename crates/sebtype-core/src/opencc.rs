//! Zero-copy binary OpenCC Simplified ↔ Traditional (`CONV` section) reader and converter.
//!
//! Shared between `sebtype-pinyin` (`zh.dict`) and `sebtype-wubi` (`wb86.dict`).
//!
//! Binary layout of a `CONV` section (little-endian):
//! - Header (32 bytes): `s2t_char_count`, `s2t_phrase_count`, `t2s_char_count`,
//!   `t2s_phrase_count`, `s2t_max_phrase_bytes`, `t2s_max_phrase_bytes`, `string_pool_bytes`,
//!   and 4 reserved padding bytes (each `u32`).
//! - `s2t_chars`: `s2t_char_count * 8` bytes of `(src_cp: u32, dst_cp: u32)` sorted by `src_cp`.
//! - `t2s_chars`: `t2s_char_count * 8` bytes of `(src_cp: u32, dst_cp: u32)` sorted by `src_cp`.
//! - `s2t_phrases`: `s2t_phrase_count * 12` bytes of `(key_off: u32, val_off: u32, key_len: u16,
//!   val_len: u16)` sorted lexicographically by key UTF-8 bytes in `string_pool`.
//! - `t2s_phrases`: `t2s_phrase_count * 12` bytes.
//! - `string_pool`: `string_pool_bytes` bytes of UTF-8 phrase keys and replacement values.
//!
//! Apache-2.0, SebType.

use std::cmp::Ordering;

pub const CONV_HEADER_SIZE: usize = 32;
pub const CONV_CHAR_SIZE: usize = 8;
pub const CONV_PHRASE_SIZE: usize = 12;

#[inline]
fn span_fits(off: usize, len: usize, limit: usize) -> bool {
    off <= limit && len <= limit - off
}

#[inline]
fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Validated byte offsets into a dictionary's `CONV` section for S→T and T→S conversion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConvTable {
    s2t_chars_off: usize,
    t2s_chars_off: usize,
    s2t_phrases_off: usize,
    t2s_phrases_off: usize,
    pool_off: usize,

    s2t_char_count: u32,
    t2s_char_count: u32,
    s2t_phrase_count: u32,
    t2s_phrase_count: u32,
    s2t_max_phrase_bytes: u32,
    t2s_max_phrase_bytes: u32,
    pool_bytes: u32,
}

impl ConvTable {
    /// Parses and bounds-checks a `CONV` section at `base[sec_offset..sec_offset + sec_size]`.
    ///
    /// Returns `None` if the header or any sub-table overflows the section bounds.
    pub fn parse(base: &[u8], sec_offset: usize, sec_size: usize) -> Option<Self> {
        if !span_fits(sec_offset, sec_size, base.len()) || sec_size < CONV_HEADER_SIZE {
            return None;
        }
        let s2t_char_count = read_u32_le(base, sec_offset);
        let s2t_phrase_count = read_u32_le(base, sec_offset + 4);
        let t2s_char_count = read_u32_le(base, sec_offset + 8);
        let t2s_phrase_count = read_u32_le(base, sec_offset + 12);
        let s2t_max_phrase_bytes = read_u32_le(base, sec_offset + 16);
        let t2s_max_phrase_bytes = read_u32_le(base, sec_offset + 20);
        let pool_bytes = read_u32_le(base, sec_offset + 24);

        let s2t_c = (s2t_char_count as usize).checked_mul(CONV_CHAR_SIZE)?;
        let t2s_c = (t2s_char_count as usize).checked_mul(CONV_CHAR_SIZE)?;
        let s2t_p = (s2t_phrase_count as usize).checked_mul(CONV_PHRASE_SIZE)?;
        let t2s_p = (t2s_phrase_count as usize).checked_mul(CONV_PHRASE_SIZE)?;

        let mut off = CONV_HEADER_SIZE;
        if !span_fits(off, s2t_c, sec_size) {
            return None;
        }
        let s2t_chars_off = sec_offset + off;
        off += s2t_c;

        if !span_fits(off, t2s_c, sec_size) {
            return None;
        }
        let t2s_chars_off = sec_offset + off;
        off += t2s_c;

        if !span_fits(off, s2t_p, sec_size) {
            return None;
        }
        let s2t_phrases_off = sec_offset + off;
        off += s2t_p;

        if !span_fits(off, t2s_p, sec_size) {
            return None;
        }
        let t2s_phrases_off = sec_offset + off;
        off += t2s_p;

        if !span_fits(off, pool_bytes as usize, sec_size) {
            return None;
        }
        let pool_off = sec_offset + off;

        Some(Self {
            s2t_chars_off,
            t2s_chars_off,
            s2t_phrases_off,
            t2s_phrases_off,
            pool_off,
            s2t_char_count,
            t2s_char_count,
            s2t_phrase_count,
            t2s_phrase_count,
            s2t_max_phrase_bytes,
            t2s_max_phrase_bytes,
            pool_bytes,
        })
    }

    /// Returns `true` if neither S→T nor T→S tables contain any entries.
    pub fn is_empty(&self) -> bool {
        self.s2t_char_count == 0
            && self.s2t_phrase_count == 0
            && self.t2s_char_count == 0
            && self.t2s_phrase_count == 0
    }

    /// Converts Simplified Chinese text to Traditional Chinese using greedy longest-phrase match
    /// followed by single-codepoint fallback.
    pub fn to_traditional(&self, data: &[u8], s: &str) -> String {
        self.convert(
            data,
            s,
            self.s2t_chars_off,
            self.s2t_char_count,
            self.s2t_phrases_off,
            self.s2t_phrase_count,
            self.s2t_max_phrase_bytes,
        )
    }

    /// Converts Traditional Chinese text to Simplified Chinese using greedy longest-phrase match
    /// followed by single-codepoint fallback.
    pub fn to_simplified(&self, data: &[u8], s: &str) -> String {
        self.convert(
            data,
            s,
            self.t2s_chars_off,
            self.t2s_char_count,
            self.t2s_phrases_off,
            self.t2s_phrase_count,
            self.t2s_max_phrase_bytes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn convert(
        &self,
        data: &[u8],
        s: &str,
        chars_off: usize,
        char_count: u32,
        phrases_off: usize,
        phrase_count: u32,
        max_phrase_bytes: u32,
    ) -> String {
        if s.is_empty() || (char_count == 0 && phrase_count == 0) {
            return s.to_owned();
        }
        let pool_off = self.pool_off;
        let pool_bytes = self.pool_bytes as usize;
        if !span_fits(pool_off, pool_bytes, data.len()) {
            return s.to_owned();
        }
        let Some(chars_bytes) = (char_count as usize).checked_mul(CONV_CHAR_SIZE) else {
            return s.to_owned();
        };
        let Some(phrases_bytes) = (phrase_count as usize).checked_mul(CONV_PHRASE_SIZE) else {
            return s.to_owned();
        };
        if !span_fits(chars_off, chars_bytes, data.len())
            || !span_fits(phrases_off, phrases_bytes, data.len())
        {
            return s.to_owned();
        }

        let find_phrase = |key: &[u8]| -> Option<&str> {
            if phrase_count == 0 {
                return None;
            }
            let mut lo = 0usize;
            let mut hi = phrase_count as usize;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let p_off = phrases_off + mid * CONV_PHRASE_SIZE;
                let key_off = read_u32_le(data, p_off) as usize;
                let key_len = read_u16_le(data, p_off + 8) as usize;
                if !span_fits(key_off, key_len, pool_bytes) {
                    return None;
                }
                let cur = &data[pool_off + key_off..pool_off + key_off + key_len];
                if cur < key {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo < phrase_count as usize {
                let p_off = phrases_off + lo * CONV_PHRASE_SIZE;
                let key_off = read_u32_le(data, p_off) as usize;
                let val_off = read_u32_le(data, p_off + 4) as usize;
                let key_len = read_u16_le(data, p_off + 8) as usize;
                let val_len = read_u16_le(data, p_off + 10) as usize;
                if span_fits(key_off, key_len, pool_bytes)
                    && span_fits(val_off, val_len, pool_bytes)
                    && &data[pool_off + key_off..pool_off + key_off + key_len] == key
                {
                    return std::str::from_utf8(
                        &data[pool_off + val_off..pool_off + val_off + val_len],
                    )
                    .ok();
                }
            }
            None
        };

        let find_char = |cp: u32| -> u32 {
            if char_count == 0 {
                return cp;
            }
            let mut lo = 0usize;
            let mut hi = char_count as usize;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let src = read_u32_le(data, chars_off + mid * CONV_CHAR_SIZE);
                match src.cmp(&cp) {
                    Ordering::Less => lo = mid + 1,
                    Ordering::Greater | Ordering::Equal => hi = mid,
                }
            }
            if lo < char_count as usize {
                let off = chars_off + lo * CONV_CHAR_SIZE;
                if read_u32_le(data, off) == cp {
                    return read_u32_le(data, off + 4);
                }
            }
            cp
        };

        // Precompute UTF-8 codepoint byte boundaries once so slicing never splits a codepoint.
        let mut bounds: Vec<usize> = Vec::with_capacity(s.len() / 2 + 2);
        let mut chars: Vec<char> = Vec::with_capacity(s.len() / 2 + 1);
        for (idx, ch) in s.char_indices() {
            bounds.push(idx);
            chars.push(ch);
        }
        bounds.push(s.len());

        let mut out = String::with_capacity(s.len());
        let n_chars = chars.len();
        let max_bytes = max_phrase_bytes as usize;
        let mut i = 0usize;
        while i < n_chars {
            let mut matched = false;
            if phrase_count > 0 && max_bytes > 0 {
                let mut max_end = i;
                while max_end < n_chars && (bounds[max_end + 1] - bounds[i]) <= max_bytes {
                    max_end += 1;
                }
                for j in (i + 1..=max_end).rev() {
                    let sub = &s.as_bytes()[bounds[i]..bounds[j]];
                    if let Some(rep) = find_phrase(sub) {
                        out.push_str(rep);
                        i = j;
                        matched = true;
                        break;
                    }
                }
            }
            if !matched {
                let ch = chars[i];
                let dst = find_char(ch as u32);
                out.push(char::from_u32(dst).unwrap_or(ch));
                i += 1;
            }
        }
        out
    }
}
