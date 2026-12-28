//! Zero-copy memory-mapped binary Chinese lexicon reader (`zh.dict`, `SBZH` v1).

mod format;

use std::path::Path;
use std::sync::OnceLock;

use sebtype_core::mmap::MappedFile;

use self::format::{
    parse_mapped, read_i16_le, read_u16_le, read_u32_le, span_fits, DictLayout, ABBR_ENTRY_SIZE,
    EMOJ_ENTRY_SIZE, HEADER_SIZE, LATN_ENTRY_SIZE, SYL_ENTRY_SIZE, TRIE_NODE_SIZE, WORD_META_SIZE,
};

/// Special marker for direct single-posting leaves in Trie `edge_target[]`.
pub const TRIE_LEAF_BIT: u32 = 0x8000_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SylEntry {
    pub text: [u8; 8],
    pub len: u8,
    pub init_id: u8,  // 1..=26
    pub final_id: u8, // 0..=10
    pub flags: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LatinMatch<'a> {
    pub text: &'a str,
    pub score: f32,
    pub kind: u8,
}

#[inline]
pub const fn posting_word_id(packed: u32) -> u32 {
    packed & 0x000f_ffff
}

#[inline]
pub fn posting_reading_penalty(packed: u32) -> f32 {
    (packed >> 20) as f32 / 64.0
}

#[inline]
pub fn pack_abbr_key(inits: &[u8]) -> u32 {
    let mut key = (inits.len() as u32) << 25;
    for (i, &init) in inits.iter().take(5).enumerate() {
        key |= ((init & 0x1f) as u32) << (20 - i * 5);
    }
    key
}

#[inline]
pub const fn is_han(cp: char) -> bool {
    let c = cp as u32;
    (c >= 0x3400 && c <= 0x4dbf) || (c >= 0x4e00 && c <= 0x9fff) || (c >= 0x20000 && c <= 0x3134f)
}

/// Initial IDs (`1..=26`): `a, b, c, ch, d, e, f, g, h, j, k, l, m, n, o, p, q, r, s, sh, t, w, x, y, z, zh`.
pub fn initial_id_of(s: &str) -> u8 {
    let b = s.as_bytes();
    if b.is_empty() {
        return 0;
    }
    if b.len() >= 2 && b[1] == b'h' {
        match b[0] {
            b'c' => return 4,  // ch
            b's' => return 20, // sh
            b'z' => return 26, // zh
            _ => {}
        }
    }
    match b[0] {
        b'a' => 1,
        b'b' => 2,
        b'c' => 3,
        b'd' => 5,
        b'e' => 6,
        b'f' => 7,
        b'g' => 8,
        b'h' => 9,
        b'j' => 10,
        b'k' => 11,
        b'l' => 12,
        b'm' => 13,
        b'n' => 14,
        b'o' => 15,
        b'p' => 16,
        b'q' => 17,
        b'r' => 18,
        b's' => 19,
        b't' => 21,
        b'w' => 22,
        b'x' => 23,
        b'y' => 24,
        b'z' => 25,
        _ => 0,
    }
}

/// Standard 9-key (T9 / 九宫格) phone keypad mapping: `2=abc .. 9=wxyz` (returns `0` for non-letters).
#[inline]
pub const fn letter_to_nine_key(c: u8) -> u8 {
    match c {
        b'a' | b'b' | b'c' => b'2',
        b'd' | b'e' | b'f' => b'3',
        b'g' | b'h' | b'i' => b'4',
        b'j' | b'k' | b'l' => b'5',
        b'm' | b'n' | b'o' => b'6',
        b'p' | b'q' | b'r' | b's' => b'7',
        b't' | b'u' | b'v' => b'8',
        b'w' | b'x' | b'y' | b'z' => b'9',
        _ => 0,
    }
}

pub fn to_nine_key_digits(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let d = letter_to_nine_key(b);
        if d == 0 {
            return String::new();
        }
        out.push(d as char);
    }
    out
}

/// Computes IEEE 802.3 CRC-32 over `data` (shared with unit tests building in-memory `zh.dict` fixtures).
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
fn partition_point_usize(
    mut lo: usize,
    mut hi: usize,
    mut pred: impl FnMut(usize) -> bool,
) -> usize {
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

fn normalize_syllable_alias(s: &str) -> String {
    let b = s.as_bytes();
    let mut norm = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if i + 1 < b.len() && b[i] == 0xc3 && b[i + 1] == 0xbc {
            norm.push(b'v');
            i += 2;
        } else {
            norm.push(b[i]);
            i += 1;
        }
    }
    if norm.as_slice() == b"lue" {
        return "lve".to_owned();
    }
    if norm.as_slice() == b"nue" {
        return "nve".to_owned();
    }
    if norm.len() >= 2 && norm[1] == b'v' && matches!(norm[0], b'j' | b'q' | b'x' | b'y') {
        norm[1] = b'u';
    }
    String::from_utf8(norm).unwrap_or_default()
}

/// Memory-mapped binary Chinese Pinyin lexicon (`zh.dict`, `SBZH` v1).
#[derive(Default)]
pub struct PinyinDict {
    mapping: Option<MappedFile>,
    layout: DictLayout,
}

impl PinyinDict {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open_file(&mut self, path: impl AsRef<Path>, offset: i64, length: i64) -> bool {
        self.close();
        let path = path.as_ref();
        if path.as_os_str().is_empty() {
            return false;
        }
        // SAFETY: `zh.dict` and read-only APK/container assets are immutable while mapped.
        let Some(mapping) =
            (unsafe { MappedFile::open_region(path, offset, length) }).map(|m| m.into_aligned(4))
        else {
            return false;
        };
        let Some(layout) = parse_mapped(mapping.as_slice()) else {
            return false;
        };
        self.mapping = Some(mapping);
        self.layout = layout;
        true
    }

    pub fn open_buffer(&mut self, bytes: Vec<u8>) -> bool {
        self.close();
        if bytes.len() < HEADER_SIZE {
            return false;
        }
        let Some(layout) = parse_mapped(&bytes) else {
            return false;
        };
        self.mapping = Some(MappedFile::from_vec(bytes));
        self.layout = layout;
        true
    }

    pub fn close(&mut self) {
        self.mapping = None;
        self.layout = DictLayout::default();
    }

    #[inline]
    pub fn valid(&self) -> bool {
        self.layout.valid && self.mapping.is_some()
    }

    #[inline]
    fn data(&self) -> &[u8] {
        self.mapping
            .as_ref()
            .map(MappedFile::as_slice)
            .unwrap_or(&[])
    }

    pub fn verify_checksum(&self) -> bool {
        if !self.valid() {
            return false;
        }
        let data = self.data();
        if data.len() < HEADER_SIZE {
            return false;
        }
        let expected = read_u32_le(data, 16);
        crc32(&data[HEADER_SIZE..]) == expected
    }

    // --- SYLB ---

    #[inline]
    pub fn syllable_count(&self) -> u16 {
        if self.layout.syl_count > 0 {
            (self.layout.syl_count - 1) as u16
        } else {
            0
        }
    }

    pub fn syllable(&self, syl_id: u16) -> SylEntry {
        if !self.valid() || (syl_id as u32) >= self.layout.syl_count {
            return SylEntry::default();
        }
        let data = self.data();
        let off = self.layout.syl_off + (syl_id as usize) * SYL_ENTRY_SIZE;
        let mut text = [0u8; 8];
        text.copy_from_slice(&data[off..off + 8]);
        SylEntry {
            text,
            len: data[off + 8],
            init_id: data[off + 9],
            final_id: data[off + 10],
            flags: data[off + 11],
        }
    }

    #[inline]
    fn syllable_bytes(&self, syl_id: u32) -> &[u8] {
        if !self.valid() || syl_id >= self.layout.syl_count {
            return &[];
        }
        let data = self.data();
        let off = self.layout.syl_off + (syl_id as usize) * SYL_ENTRY_SIZE;
        let len = data[off + 8] as usize;
        &data[off..off + len]
    }

    pub fn syllable_text(&self, syl_id: u16) -> &str {
        std::str::from_utf8(self.syllable_bytes(syl_id as u32)).unwrap_or("")
    }

    /// Exact lookup with spelling alias normalization (`lue->lve`, `nue->nve`, `jv/qv/xv/yv->ju/qu/xu/yu`).
    /// Returns `0` if not found.
    pub fn find_syllable(&self, s: &str) -> u16 {
        if !self.valid() || s.is_empty() || s.len() > 7 {
            return 0;
        }
        let norm = normalize_syllable_alias(s);
        let norm_b = norm.as_bytes();
        let lo = partition_point_u32(1, self.layout.syl_count, |mid| {
            self.syllable_bytes(mid) < norm_b
        });
        if lo < self.layout.syl_count && self.syllable_bytes(lo) == norm_b {
            lo as u16
        } else {
            0
        }
    }

    /// Returns contiguous `[lo, hi]` inclusive range of syllable IDs starting with `prefix` (or `(1, 0)` if empty).
    pub fn syllable_prefix_range(&self, prefix: &str) -> (u16, u16) {
        if !self.valid() || prefix.is_empty() || prefix.len() > 7 {
            return (1, 0);
        }
        let norm = normalize_syllable_alias(prefix);
        let norm_b = norm.as_bytes();
        if norm_b.is_empty() {
            return (1, 0);
        }
        let start = partition_point_u32(1, self.layout.syl_count, |mid| {
            self.syllable_bytes(mid) < norm_b
        });
        let mut upper = norm_b.to_vec();
        let end = match upper.last_mut().and_then(|last| {
            let next = last.checked_add(1)?;
            *last = next;
            Some(())
        }) {
            Some(()) => partition_point_u32(start, self.layout.syl_count, |mid| {
                self.syllable_bytes(mid) < upper.as_slice()
            }),
            None => self.layout.syl_count,
        };
        if start >= end {
            (1, 0)
        } else {
            (start as u16, (end - 1) as u16)
        }
    }

    // --- CHAR ---

    fn char_cp_at(&self, idx: usize) -> u32 {
        read_u32_le(self.data(), self.layout.char_cps_off + idx * 4)
    }

    fn find_char_index(&self, cp: u32) -> Option<usize> {
        let count = self.layout.char_count as usize;
        if !self.valid() || count == 0 {
            return None;
        }
        let lo = partition_point_usize(0, count, |mid| self.char_cp_at(mid) < cp);
        (lo < count && self.char_cp_at(lo) == cp).then_some(lo)
    }

    pub fn char_reading_ids(&self, cp: char) -> Vec<u16> {
        let Some(idx) = self.find_char_index(cp as u32) else {
            return Vec::new();
        };
        let data = self.data();
        let from = read_u32_le(data, self.layout.char_read_offs_off + idx * 4);
        let to = read_u32_le(data, self.layout.char_read_offs_off + (idx + 1) * 4);
        if from > to || to > self.layout.char_read_count {
            return Vec::new();
        }
        (from as usize..to as usize)
            .map(|i| read_u16_le(data, self.layout.char_read_syls_off + i * 2))
            .collect()
    }

    pub fn char_readings(&self, cp: char) -> Vec<String> {
        self.char_reading_ids(cp)
            .into_iter()
            .filter(|&sid| sid > 0 && (sid as u32) < self.layout.syl_count)
            .map(|sid| self.syllable_text(sid).to_owned())
            .collect()
    }

    /// Returns `(syllable, reading_penalty)` for every reading of `cp` in `CHAR`, using the
    /// 1-char posting penalty stored in `TRIE`/`POST`. Readings pruned from single-char postings
    /// for being ultra-rare (`ratio < 0.002`) receive a `6.0`-nat penalty when `cp` itself is
    /// present as a 1-char word in the dictionary.
    pub fn char_readings_with_penalty(&self, cp: char) -> Vec<(String, f32)> {
        let Some(char_idx) = self.find_char_index(cp as u32) else {
            return Vec::new();
        };
        let char_id = char_idx as u16;
        let data = self.data();
        let mut has_any_single_posting = false;
        let results: Vec<(String, Option<f32>)> = self
            .char_reading_ids(cp)
            .into_iter()
            .filter(|&sid| sid > 0 && (sid as u32) < self.layout.syl_count)
            .map(|sid| {
                let mut found_pen: Option<f32> = None;
                if let Some(tgt) = self.trie_step(0, sid) {
                    let (pstart, pcount) = self.postings_range(tgt);
                    for i in 0..pcount {
                        let packed = self.posting_at(pstart + i);
                        let wid = posting_word_id(packed);
                        if wid < self.layout.word_count {
                            let (char_off, char_len, _) = self.word_meta(wid);
                            if char_len == 1
                                && (char_off as usize) < self.layout.word_total_chars as usize
                                && read_u16_le(
                                    data,
                                    self.layout.word_chars_off + (char_off as usize) * 2,
                                ) == char_id
                            {
                                found_pen = Some(posting_reading_penalty(packed));
                                has_any_single_posting = true;
                                break;
                            }
                        }
                    }
                }
                (self.syllable_text(sid).to_owned(), found_pen)
            })
            .collect();
        let missing_pen = if has_any_single_posting { 6.0 } else { 0.0 };
        results
            .into_iter()
            .map(|(syl, pen)| (syl, pen.unwrap_or(missing_pen)))
            .collect()
    }

    pub fn char_codepoint(&self, char_id: u16) -> u32 {
        if !self.valid() || (char_id as u32) >= self.layout.char_count {
            return 0;
        }
        self.char_cp_at(char_id as usize)
    }

    // --- WORD ---

    #[inline]
    pub fn word_count(&self) -> u32 {
        self.layout.word_count
    }

    #[inline]
    fn word_meta(&self, word_id: u32) -> (u32, u16, i16) {
        let data = self.data();
        let off = self.layout.words_off + (word_id as usize) * WORD_META_SIZE;
        (
            read_u32_le(data, off),
            read_u16_le(data, off + 4),
            read_i16_le(data, off + 6),
        )
    }

    pub fn word_text(&self, word_id: u32) -> String {
        if !self.valid() || word_id >= self.layout.word_count {
            return String::new();
        }
        let (char_off, char_len, _) = self.word_meta(word_id);
        if !span_fits(
            char_off as usize,
            char_len as usize,
            self.layout.word_total_chars as usize,
        ) {
            return String::new();
        }
        let data = self.data();
        let mut out = String::with_capacity((char_len as usize) * 3);
        for i in 0..char_len as usize {
            let cid = read_u16_le(
                data,
                self.layout.word_chars_off + ((char_off as usize) + i) * 2,
            );
            if (cid as u32) < self.layout.char_count {
                if let Some(ch) = char::from_u32(self.char_cp_at(cid as usize)) {
                    out.push(ch);
                }
            }
        }
        out
    }

    pub fn word_char_len(&self, word_id: u32) -> u16 {
        if !self.valid() || word_id >= self.layout.word_count {
            return 0;
        }
        self.word_meta(word_id).1
    }

    pub fn word_unigram(&self, word_id: u32) -> f32 {
        if !self.valid() || word_id >= self.layout.word_count {
            return -20.0;
        }
        (self.word_meta(word_id).2 as f32) / 256.0
    }

    /// Exact surface lookup for a 1..=4 Han codepoint word via CHAR readings + SYLB trie.
    /// Returns `u32::MAX` if absent.
    pub fn find_word_id(&self, cps: &[char]) -> u32 {
        self.find_word_id_opt(cps).unwrap_or(u32::MAX)
    }

    fn find_word_id_opt(&self, cps: &[char]) -> Option<u32> {
        if !self.valid()
            || cps.is_empty()
            || cps.len() > 4
            || self.layout.char_count == 0
            || self.layout.word_count == 0
            || self.layout.trie_node_count == 0
        {
            return None;
        }
        let len = cps.len();
        let mut char_ids = [0u16; 4];
        let mut reading_ranges = [(0u32, 0u32); 4];
        let data = self.data();
        for (i, &cp) in cps.iter().enumerate() {
            let idx = self.find_char_index(cp as u32)?;
            if idx > 0xffff {
                return None;
            }
            let from = read_u32_le(data, self.layout.char_read_offs_off + idx * 4);
            let to = read_u32_le(data, self.layout.char_read_offs_off + (idx + 1) * 4);
            if from >= to || to > self.layout.char_read_count {
                return None;
            }
            char_ids[i] = idx as u16;
            reading_ranges[i] = (from, to);
        }

        const MAX_DFS_STEPS: i32 = 64;
        let mut steps = 0i32;

        fn dfs(
            dict: &PinyinDict,
            char_ids: &[u16],
            reading_ranges: &[(u32, u32)],
            node_idx: u32,
            depth: usize,
            steps: &mut i32,
        ) -> Option<u32> {
            if *steps >= MAX_DFS_STEPS {
                return None;
            }
            let (from, to) = reading_ranges[depth];
            let data = dict.data();
            let len = char_ids.len();
            for r_i in from as usize..to as usize {
                *steps += 1;
                if *steps > MAX_DFS_STEPS {
                    return None;
                }
                let sid = read_u16_le(data, dict.layout.char_read_syls_off + r_i * 2);
                let Some(target) = dict.trie_step(node_idx, sid) else {
                    continue;
                };
                if depth + 1 == len {
                    let mut found = None;
                    dict.for_each_posting(target, |packed| {
                        if found.is_some() {
                            return;
                        }
                        let wid = posting_word_id(packed);
                        if wid >= dict.layout.word_count {
                            return;
                        }
                        let (char_off, char_len, _) = dict.word_meta(wid);
                        if char_len as usize != len
                            || !span_fits(
                                char_off as usize,
                                len,
                                dict.layout.word_total_chars as usize,
                            )
                        {
                            return;
                        }
                        let matches = char_ids.iter().enumerate().all(|(k, &cid)| {
                            read_u16_le(
                                data,
                                dict.layout.word_chars_off + ((char_off as usize) + k) * 2,
                            ) == cid
                        });
                        if matches {
                            found = Some(wid);
                        }
                    });
                    if found.is_some() {
                        return found;
                    }
                } else if (target & TRIE_LEAF_BIT) == 0 {
                    if let Some(wid) = dfs(dict, char_ids, reading_ranges, target, depth + 1, steps)
                    {
                        return Some(wid);
                    }
                }
            }
            None
        }

        dfs(
            self,
            &char_ids[..len],
            &reading_ranges[..len],
            0,
            0,
            &mut steps,
        )
    }

    /// Resolves the longest matching trailing 1..=4 Han-character word in `simplified_context`
    /// that has outgoing bigrams (stopping at whitespace/punctuation/non-Han). Returns `u32::MAX` if none matches.
    pub fn resolve_trailing_word_id(&self, simplified_context: &str) -> u32 {
        if !self.valid() || simplified_context.is_empty() || self.layout.bigr_count == 0 {
            return u32::MAX;
        }
        let mut start = simplified_context.len().saturating_sub(32);
        while start < simplified_context.len() && !simplified_context.is_char_boundary(start) {
            start += 1;
        }
        let mut trailing = ['\0'; 4];
        let mut count = 0usize;
        for ch in simplified_context[start..].chars().rev() {
            if !is_han(ch) || count >= 4 {
                break;
            }
            trailing[count] = ch;
            count += 1;
        }
        if count == 0 {
            return u32::MAX;
        }
        trailing[..count].reverse();

        for len in (1..=count).rev() {
            if let Some(wid) = self.find_word_id_opt(&trailing[count - len..count]) {
                if self.has_bigrams(wid) {
                    return wid;
                }
                // Don't split a known 2-char word without bigrams into its final single character.
                if len == 2 {
                    break;
                }
            }
        }
        u32::MAX
    }

    // --- TRIE + POST ---

    #[inline]
    pub fn trie_node_count(&self) -> u32 {
        self.layout.trie_node_count
    }

    #[inline]
    fn trie_node(&self, node_idx: u32) -> (u32, u32, u16, u16) {
        let data = self.data();
        let off = self.layout.trie_nodes_off + (node_idx as usize) * TRIE_NODE_SIZE;
        (
            read_u32_le(data, off),
            read_u32_le(data, off + 4),
            read_u16_le(data, off + 8),
            read_u16_le(data, off + 10),
        )
    }

    /// Advances from an internal node (`node_idx < trie_node_count()`) along `syl_id`.
    /// Returns `Some(target)` (either an internal node index or a `TRIE_LEAF_BIT` direct posting) if found.
    pub fn trie_step(&self, node_idx: u32, syl_id: u16) -> Option<u32> {
        if !self.valid() || node_idx >= self.layout.trie_node_count {
            return None;
        }
        let (child_start, _, child_count, _) = self.trie_node(node_idx);
        let child_start = child_start as usize;
        let child_count = child_count as usize;
        if !span_fits(
            child_start,
            child_count,
            self.layout.trie_edge_count as usize,
        ) {
            return None;
        }
        let data = self.data();
        let syl_off = self.layout.trie_edge_syl_off;
        let lo = partition_point_usize(0, child_count, |mid| {
            read_u16_le(data, syl_off + (child_start + mid) * 2) < syl_id
        });
        if lo < child_count && read_u16_le(data, syl_off + (child_start + lo) * 2) == syl_id {
            Some(read_u32_le(
                data,
                self.layout.trie_edge_target_off + (child_start + lo) * 4,
            ))
        } else {
            None
        }
    }

    /// Iterates all children of internal `node_idx` whose `syl_id` is in `[lo_syl, hi_syl]`.
    pub fn trie_range<F: FnMut(u16, u32)>(
        &self,
        node_idx: u32,
        lo_syl: u16,
        hi_syl: u16,
        mut f: F,
    ) {
        if !self.valid() || node_idx >= self.layout.trie_node_count || lo_syl > hi_syl {
            return;
        }
        let (child_start, _, child_count, _) = self.trie_node(node_idx);
        let child_start = child_start as usize;
        let child_count = child_count as usize;
        if !span_fits(
            child_start,
            child_count,
            self.layout.trie_edge_count as usize,
        ) {
            return;
        }
        let data = self.data();
        let syl_off = self.layout.trie_edge_syl_off;
        let lo = partition_point_usize(0, child_count, |mid| {
            read_u16_le(data, syl_off + (child_start + mid) * 2) < lo_syl
        });
        for i in lo..child_count {
            let cur = read_u16_le(data, syl_off + (child_start + i) * 2);
            if cur > hi_syl {
                break;
            }
            let tgt = read_u32_le(
                data,
                self.layout.trie_edge_target_off + (child_start + i) * 4,
            );
            f(cur, tgt);
        }
    }

    /// Returns `(start_index, count)` into the POST array for `target` (internal node or `TRIE_LEAF_BIT` leaf).
    #[inline]
    pub fn postings_range(&self, target: u32) -> (usize, usize) {
        if !self.valid() {
            return (0, 0);
        }
        if (target & TRIE_LEAF_BIT) != 0 {
            let pidx = (target & !TRIE_LEAF_BIT) as usize;
            return if pidx < self.layout.posting_count as usize {
                (pidx, 1)
            } else {
                (0, 0)
            };
        }
        if target >= self.layout.trie_node_count {
            return (0, 0);
        }
        let (_, post_start, _, post_count) = self.trie_node(target);
        let start = post_start as usize;
        let count = post_count as usize;
        if !span_fits(start, count, self.layout.posting_count as usize) {
            return (0, 0);
        }
        (start, count)
    }

    #[inline]
    pub fn posting_at(&self, index: usize) -> u32 {
        read_u32_le(self.data(), self.layout.postings_off + index * 4)
    }

    #[inline]
    pub fn for_each_posting<F: FnMut(u32)>(&self, target: u32, mut f: F) {
        let (start, count) = self.postings_range(target);
        let data = self.data();
        for i in start..start + count {
            f(read_u32_le(data, self.layout.postings_off + i * 4));
        }
    }

    pub fn postings_for(&self, target: u32) -> Vec<u32> {
        let (start, count) = self.postings_range(target);
        let data = self.data();
        (start..start + count)
            .map(|i| read_u32_le(data, self.layout.postings_off + i * 4))
            .collect()
    }

    // --- ABBR ---

    pub fn abbr_lookup_range(&self, abbr_key: u32) -> (usize, usize) {
        if !self.valid() || self.layout.abbr_count == 0 {
            return (0, 0);
        }
        let data = self.data();
        let count = self.layout.abbr_count as usize;
        let lo = partition_point_usize(0, count, |mid| {
            read_u32_le(data, self.layout.abbr_entries_off + mid * ABBR_ENTRY_SIZE) < abbr_key
        });
        if lo >= count {
            return (0, 0);
        }
        let off = self.layout.abbr_entries_off + lo * ABBR_ENTRY_SIZE;
        if read_u32_le(data, off) != abbr_key {
            return (0, 0);
        }
        let ref_start = read_u32_le(data, off + 4) as usize;
        let ref_count = read_u32_le(data, off + 8) as usize;
        if !span_fits(ref_start, ref_count, self.layout.abbr_word_count as usize) {
            return (0, 0);
        }
        (ref_start, ref_count)
    }

    #[inline]
    pub fn abbr_word_at(&self, index: usize) -> u32 {
        read_u32_le(self.data(), self.layout.abbr_words_off + index * 4)
    }

    pub fn abbr_lookup(&self, abbr_key: u32) -> Vec<u32> {
        let (start, count) = self.abbr_lookup_range(abbr_key);
        let data = self.data();
        (start..start + count)
            .map(|i| read_u32_le(data, self.layout.abbr_words_off + i * 4))
            .collect()
    }

    // --- BIGR ---

    pub fn has_bigrams(&self, prev_word_id: u32) -> bool {
        if !self.valid()
            || self.layout.bigr_count == 0
            || prev_word_id >= self.layout.bigr_word_count
        {
            return false;
        }
        let data = self.data();
        let from = read_u32_le(
            data,
            self.layout.bigr_offsets_off + (prev_word_id as usize) * 4,
        );
        let to = read_u32_le(
            data,
            self.layout.bigr_offsets_off + (prev_word_id as usize + 1) * 4,
        );
        from < to && to <= self.layout.bigr_count
    }

    pub fn bigram_log_prob(&self, prev_word_id: u32, next_word_id: u32) -> Option<f32> {
        if !self.valid()
            || self.layout.bigr_count == 0
            || prev_word_id >= self.layout.bigr_word_count
        {
            return None;
        }
        let data = self.data();
        let from = read_u32_le(
            data,
            self.layout.bigr_offsets_off + (prev_word_id as usize) * 4,
        );
        let to = read_u32_le(
            data,
            self.layout.bigr_offsets_off + (prev_word_id as usize + 1) * 4,
        );
        if from >= to || to > self.layout.bigr_count {
            return None;
        }
        let lo = partition_point_u32(from, to, |mid| {
            let entry = read_u32_le(data, self.layout.bigr_entries_off + (mid as usize) * 4);
            (entry & 0x000f_ffff) < next_word_id
        });
        if lo < to {
            let entry = read_u32_le(data, self.layout.bigr_entries_off + (lo as usize) * 4);
            if (entry & 0x000f_ffff) == next_word_id {
                return Some(-((entry >> 20) as f32) / 64.0);
            }
        }
        None
    }

    // --- CONV (OpenCC s2t & t2s) ---

    pub fn to_traditional(&self, s: &str) -> String {
        if !self.valid() {
            return s.to_owned();
        }
        self.layout.conv.to_traditional(self.data(), s)
    }

    pub fn to_simplified(&self, s: &str) -> String {
        if !self.valid() {
            return s.to_owned();
        }
        self.layout.conv.to_simplified(self.data(), s)
    }

    // --- EMOJ ---

    pub fn lookup_emoji(&self, han_word: &str) -> Vec<String> {
        if !self.valid() || self.layout.emoj_count == 0 || han_word.is_empty() {
            return Vec::new();
        }
        let data = self.data();
        let pool_off = self.layout.emoj_pool_off;
        let pool_bytes = self.layout.emoj_pool_bytes as usize;
        let key = han_word.as_bytes();
        let count = self.layout.emoj_count as usize;
        let mut corrupt = false;
        let lo = partition_point_usize(0, count, |mid| {
            let off = self.layout.emoj_entries_off + mid * EMOJ_ENTRY_SIZE;
            let key_off = read_u32_le(data, off) as usize;
            let key_len = read_u16_le(data, off + 8) as usize;
            if !span_fits(key_off, key_len, pool_bytes) {
                corrupt = true;
                return false;
            }
            &data[pool_off + key_off..pool_off + key_off + key_len] < key
        });
        if corrupt || lo >= count {
            return Vec::new();
        }
        let off = self.layout.emoj_entries_off + lo * EMOJ_ENTRY_SIZE;
        let key_off = read_u32_le(data, off) as usize;
        let val_off = read_u32_le(data, off + 4) as usize;
        let key_len = read_u16_le(data, off + 8) as usize;
        let val_len = read_u16_le(data, off + 10) as usize;
        if !span_fits(key_off, key_len, pool_bytes) || !span_fits(val_off, val_len, pool_bytes) {
            return Vec::new();
        }
        if &data[pool_off + key_off..pool_off + key_off + key_len] != key {
            return Vec::new();
        }
        data[pool_off + val_off..pool_off + val_off + val_len]
            .split(|&b| b == 0x1f)
            .filter(|part| !part.is_empty())
            .filter_map(|part| std::str::from_utf8(part).ok())
            .map(str::to_owned)
            .collect()
    }

    // --- LATN ---

    pub fn lookup_latin(&self, lower_ascii: &str) -> Vec<LatinMatch<'_>> {
        if !self.valid() || self.layout.latn_count == 0 || lower_ascii.is_empty() {
            return Vec::new();
        }
        let data = self.data();
        let pool_off = self.layout.latn_pool_off;
        let pool_bytes = self.layout.latn_pool_bytes as usize;
        let key = lower_ascii.as_bytes();
        let count = self.layout.latn_count as usize;
        let mut corrupt = false;
        let lo = partition_point_usize(0, count, |mid| {
            let off = self.layout.latn_entries_off + mid * LATN_ENTRY_SIZE;
            let key_off = read_u32_le(data, off) as usize;
            let key_len = read_u16_le(data, off + 8) as usize;
            if !span_fits(key_off, key_len, pool_bytes) {
                corrupt = true;
                return false;
            }
            &data[pool_off + key_off..pool_off + key_off + key_len] < key
        });
        if corrupt {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in lo..count {
            let off = self.layout.latn_entries_off + i * LATN_ENTRY_SIZE;
            let key_off = read_u32_le(data, off) as usize;
            let val_off = read_u32_le(data, off + 4) as usize;
            let key_len = read_u16_le(data, off + 8) as usize;
            let val_len = read_u16_le(data, off + 10) as usize;
            if !span_fits(key_off, key_len, pool_bytes) || !span_fits(val_off, val_len, pool_bytes)
            {
                break;
            }
            if &data[pool_off + key_off..pool_off + key_off + key_len] != key {
                break;
            }
            let score_q8 = read_i16_le(data, off + 12);
            let kind = data[off + 14];
            if let Ok(text) =
                std::str::from_utf8(&data[pool_off + val_off..pool_off + val_off + val_len])
            {
                out.push(LatinMatch {
                    text,
                    score: (score_q8 as f32) / 256.0,
                    kind,
                });
            }
        }
        out
    }
}
