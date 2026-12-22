// SebType core: mmapped binary Chinese lexicon reader (zh.dict, SBZH v1). Apache-2.0, SebType.

use std::cmp::Ordering;
use std::path::Path;
use std::sync::OnceLock;

use crate::mmap::Mapping;

/// Special marker for direct single-posting leaves in Trie `edge_target[]`.
pub const TRIE_LEAF_BIT: u32 = 0x8000_0000;

const HEADER_SIZE: usize = 24;
const SECTION_DESC_SIZE: usize = 16;
const SYL_ENTRY_SIZE: usize = 12;
const CHAR_HEADER_SIZE: usize = 16;
const WORD_HEADER_SIZE: usize = 16;
const WORD_META_SIZE: usize = 8;
const TRIE_HEADER_SIZE: usize = 16;
const TRIE_NODE_SIZE: usize = 12;
const ABBR_HEADER_SIZE: usize = 16;
const ABBR_ENTRY_SIZE: usize = 12;
const BIGR_HEADER_SIZE: usize = 16;
const CONV_HEADER_SIZE: usize = 32;
const CONV_CHAR_SIZE: usize = 8;
const CONV_PHRASE_SIZE: usize = 12;
const EMOJ_HEADER_SIZE: usize = 16;
const EMOJ_ENTRY_SIZE: usize = 12;
const LATN_HEADER_SIZE: usize = 16;
const LATN_ENTRY_SIZE: usize = 16;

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
    let len = inits.len();
    let mut key = (len as u32) << 25;
    for (i, &init) in inits.iter().take(5).enumerate() {
        key |= ((init & 0x1f) as u32) << (20 - i * 5);
    }
    key
}

#[inline]
pub const fn is_han(cp: char) -> bool {
    let c = cp as u32;
    (c >= 0x3400 && c <= 0x4dbf)
        || (c >= 0x4e00 && c <= 0x9fff)
        || (c >= 0x20000 && c <= 0x3134f)
}

/// Initial IDs (1..=26): a,b,c,ch,d,e,f,g,h,j,k,l,m,n,o,p,q,r,s,sh,t,w,x,y,z,zh.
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

/// Compute IEEE CRC-32 (shared with unit tests that build in-memory `zh.dict` fixtures).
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
fn read_i16_le(buf: &[u8], off: usize) -> i16 {
    i16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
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

#[derive(Clone, Copy, Default)]
struct SectionDesc {
    offset: usize,
    size: usize,
    count: u32,
}

#[derive(Default)]
struct DictLayout {
    valid: bool,

    // SYLB
    syl_off: usize,
    syl_count: u32,

    // CHAR
    char_cps_off: usize,
    char_read_offs_off: usize,
    char_read_syls_off: usize,
    char_count: u32,
    char_read_count: u32,

    // WORD
    words_off: usize,
    word_chars_off: usize,
    word_count: u32,
    word_total_chars: u32,

    // TRIE
    trie_nodes_off: usize,
    trie_edge_target_off: usize,
    trie_edge_syl_off: usize,
    trie_node_count: u32,
    trie_edge_count: u32,

    // POST
    postings_off: usize,
    posting_count: u32,

    // ABBR
    abbr_entries_off: usize,
    abbr_words_off: usize,
    abbr_count: u32,
    abbr_word_count: u32,

    // BIGR
    bigr_offsets_off: usize,
    bigr_entries_off: usize,
    bigr_word_count: u32,
    bigr_count: u32,

    // CONV
    s2t_chars_off: usize,
    t2s_chars_off: usize,
    s2t_phrases_off: usize,
    t2s_phrases_off: usize,
    conv_pool_off: usize,
    s2t_char_count: u32,
    t2s_char_count: u32,
    s2t_phrase_count: u32,
    t2s_phrase_count: u32,
    s2t_max_phrase_bytes: u32,
    t2s_max_phrase_bytes: u32,
    conv_pool_bytes: u32,

    // EMOJ
    emoj_entries_off: usize,
    emoj_pool_off: usize,
    emoj_count: u32,
    emoj_pool_bytes: u32,

    // LATN
    latn_entries_off: usize,
    latn_pool_off: usize,
    latn_count: u32,
    latn_pool_bytes: u32,
}

#[derive(Default)]
pub struct PinyinDict {
    mapping: Option<Mapping>,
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
        let Some(mapping) = Mapping::open_file(path, offset, length) else {
            return false;
        };
        let Some(layout) = Self::parse_mapped(mapping.as_slice()) else {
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
        let Some(layout) = Self::parse_mapped(&bytes) else {
            return false;
        };
        self.mapping = Some(Mapping::Owned(bytes));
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
        self.mapping.as_ref().map(Mapping::as_slice).unwrap_or(&[])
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

    fn parse_mapped(base: &[u8]) -> Option<DictLayout> {
        let size = base.len();
        if size < HEADER_SIZE {
            return None;
        }
        if &base[0..4] != b"SBZH" {
            return None;
        }
        let version = read_u32_le(base, 4);
        let file_size = read_u32_le(base, 12) as usize;
        let section_count = read_u32_le(base, 20);
        if version != 1 || file_size != size || section_count == 0 || section_count > 32 {
            return None;
        }
        let dir_bytes = (section_count as usize).checked_mul(SECTION_DESC_SIZE)?;
        if !span_fits(HEADER_SIZE, dir_bytes, size) {
            return None;
        }

        let find_section = |tag: &[u8; 4]| -> Option<SectionDesc> {
            for i in 0..section_count as usize {
                let off = HEADER_SIZE + i * SECTION_DESC_SIZE;
                if &base[off..off + 4] == tag {
                    let s_off = read_u32_le(base, off + 4) as usize;
                    let s_size = read_u32_le(base, off + 8) as usize;
                    let s_count = read_u32_le(base, off + 12);
                    if (s_off % 8) != 0 || !span_fits(s_off, s_size, size) {
                        return None;
                    }
                    return Some(SectionDesc {
                        offset: s_off,
                        size: s_size,
                        count: s_count,
                    });
                }
            }
            None
        };

        let mut layout = DictLayout::default();

        // 1. SYLB (required)
        let sec = find_section(b"SYLB")?;
        if sec.count < 2
            || sec.count > 1024
            || (sec.count as usize).checked_mul(SYL_ENTRY_SIZE)? > sec.size
        {
            return None;
        }
        layout.syl_off = sec.offset;
        layout.syl_count = sec.count;
        for i in 0..sec.count as usize {
            let len = base[sec.offset + i * SYL_ENTRY_SIZE + 8];
            if len > 7 {
                return None;
            }
        }

        // 2. CHAR (required)
        let sec = find_section(b"CHAR")?;
        if sec.size < CHAR_HEADER_SIZE {
            return None;
        }
        {
            let char_count = read_u32_le(base, sec.offset);
            let reading_count = read_u32_le(base, sec.offset + 4);
            if char_count > 65535 {
                return None;
            }
            let mut off = CHAR_HEADER_SIZE;
            let cps_bytes = (char_count as usize).checked_mul(4)?;
            let roff_bytes = (char_count as usize + 1).checked_mul(4)?;
            let rsyl_bytes = (reading_count as usize).checked_mul(2)?;
            if !span_fits(off, cps_bytes, sec.size) {
                return None;
            }
            layout.char_cps_off = sec.offset + off;
            off += cps_bytes;
            if !span_fits(off, roff_bytes, sec.size) {
                return None;
            }
            layout.char_read_offs_off = sec.offset + off;
            off += roff_bytes;
            if !span_fits(off, rsyl_bytes, sec.size) {
                return None;
            }
            layout.char_read_syls_off = sec.offset + off;
            layout.char_count = char_count;
            layout.char_read_count = reading_count;
            let last_read_off =
                read_u32_le(base, layout.char_read_offs_off + (char_count as usize) * 4);
            if last_read_off > reading_count {
                return None;
            }
        }

        // 3. WORD (required)
        let sec = find_section(b"WORD")?;
        if sec.size < WORD_HEADER_SIZE {
            return None;
        }
        {
            let word_count = read_u32_le(base, sec.offset);
            let total_chars = read_u32_le(base, sec.offset + 4);
            let mut off = WORD_HEADER_SIZE;
            let meta_bytes = (word_count as usize).checked_mul(WORD_META_SIZE)?;
            let ch_bytes = (total_chars as usize).checked_mul(2)?;
            if !span_fits(off, meta_bytes, sec.size) {
                return None;
            }
            layout.words_off = sec.offset + off;
            off += meta_bytes;
            if !span_fits(off, ch_bytes, sec.size) {
                return None;
            }
            layout.word_chars_off = sec.offset + off;
            layout.word_count = word_count;
            layout.word_total_chars = total_chars;
        }

        // 4. TRIE (required)
        let sec = find_section(b"TRIE")?;
        if sec.size < TRIE_HEADER_SIZE {
            return None;
        }
        {
            let node_count = read_u32_le(base, sec.offset);
            let edge_count = read_u32_le(base, sec.offset + 4);
            let mut off = TRIE_HEADER_SIZE;
            let node_bytes = (node_count as usize).checked_mul(TRIE_NODE_SIZE)?;
            let tgt_bytes = (edge_count as usize).checked_mul(4)?;
            let syl_bytes = (edge_count as usize).checked_mul(2)?;
            if node_count == 0 || !span_fits(off, node_bytes, sec.size) {
                return None;
            }
            layout.trie_nodes_off = sec.offset + off;
            off += node_bytes;
            if !span_fits(off, tgt_bytes, sec.size) {
                return None;
            }
            layout.trie_edge_target_off = sec.offset + off;
            off += tgt_bytes;
            if !span_fits(off, syl_bytes, sec.size) {
                return None;
            }
            layout.trie_edge_syl_off = sec.offset + off;
            layout.trie_node_count = node_count;
            layout.trie_edge_count = edge_count;
        }

        // 5. POST (required)
        let sec = find_section(b"POST")?;
        if (sec.count as usize).checked_mul(4)? > sec.size {
            return None;
        }
        layout.postings_off = sec.offset;
        layout.posting_count = sec.count;

        // 6. ABBR (optional)
        if let Some(sec) = find_section(b"ABBR") {
            if sec.size >= ABBR_HEADER_SIZE {
                let key_count = read_u32_le(base, sec.offset);
                let word_ref_count = read_u32_le(base, sec.offset + 4);
                let mut off = ABBR_HEADER_SIZE;
                let ent_bytes = (key_count as usize).checked_mul(ABBR_ENTRY_SIZE)?;
                let wid_bytes = (word_ref_count as usize).checked_mul(4)?;
                if !span_fits(off, ent_bytes, sec.size) {
                    return None;
                }
                layout.abbr_entries_off = sec.offset + off;
                off += ent_bytes;
                if !span_fits(off, wid_bytes, sec.size) {
                    return None;
                }
                layout.abbr_words_off = sec.offset + off;
                layout.abbr_count = key_count;
                layout.abbr_word_count = word_ref_count;
            }
        }

        // 7. BIGR (optional)
        if let Some(sec) = find_section(b"BIGR") {
            if sec.size >= BIGR_HEADER_SIZE {
                let word_count = read_u32_le(base, sec.offset);
                let bigram_count = read_u32_le(base, sec.offset + 4);
                if bigram_count > 0 && word_count > 0 {
                    if word_count > (1u32 << 20) {
                        return None;
                    }
                    let mut off = BIGR_HEADER_SIZE;
                    let off_bytes = (word_count as usize + 1).checked_mul(4)?;
                    let ent_bytes = (bigram_count as usize).checked_mul(4)?;
                    if !span_fits(off, off_bytes, sec.size) {
                        return None;
                    }
                    layout.bigr_offsets_off = sec.offset + off;
                    off += off_bytes;
                    if !span_fits(off, ent_bytes, sec.size) {
                        return None;
                    }
                    layout.bigr_entries_off = sec.offset + off;
                    layout.bigr_word_count = word_count;
                    layout.bigr_count = bigram_count;
                    let last_bigr =
                        read_u32_le(base, layout.bigr_offsets_off + (word_count as usize) * 4);
                    if last_bigr > bigram_count {
                        return None;
                    }
                }
            }
        }

        // 8. CONV (optional)
        if let Some(sec) = find_section(b"CONV") {
            if sec.size >= CONV_HEADER_SIZE {
                let s2t_char_count = read_u32_le(base, sec.offset);
                let s2t_phrase_count = read_u32_le(base, sec.offset + 4);
                let t2s_char_count = read_u32_le(base, sec.offset + 8);
                let t2s_phrase_count = read_u32_le(base, sec.offset + 12);
                let s2t_max_phrase_bytes = read_u32_le(base, sec.offset + 16);
                let t2s_max_phrase_bytes = read_u32_le(base, sec.offset + 20);
                let string_pool_bytes = read_u32_le(base, sec.offset + 24);
                let mut off = CONV_HEADER_SIZE;
                let s2t_c = (s2t_char_count as usize).checked_mul(CONV_CHAR_SIZE)?;
                let t2s_c = (t2s_char_count as usize).checked_mul(CONV_CHAR_SIZE)?;
                let s2t_p = (s2t_phrase_count as usize).checked_mul(CONV_PHRASE_SIZE)?;
                let t2s_p = (t2s_phrase_count as usize).checked_mul(CONV_PHRASE_SIZE)?;
                if !span_fits(off, s2t_c, sec.size) {
                    return None;
                }
                layout.s2t_chars_off = sec.offset + off;
                off += s2t_c;
                if !span_fits(off, t2s_c, sec.size) {
                    return None;
                }
                layout.t2s_chars_off = sec.offset + off;
                off += t2s_c;
                if !span_fits(off, s2t_p, sec.size) {
                    return None;
                }
                layout.s2t_phrases_off = sec.offset + off;
                off += s2t_p;
                if !span_fits(off, t2s_p, sec.size) {
                    return None;
                }
                layout.t2s_phrases_off = sec.offset + off;
                off += t2s_p;
                if !span_fits(off, string_pool_bytes as usize, sec.size) {
                    return None;
                }
                layout.conv_pool_off = sec.offset + off;
                layout.s2t_char_count = s2t_char_count;
                layout.t2s_char_count = t2s_char_count;
                layout.s2t_phrase_count = s2t_phrase_count;
                layout.t2s_phrase_count = t2s_phrase_count;
                layout.s2t_max_phrase_bytes = s2t_max_phrase_bytes;
                layout.t2s_max_phrase_bytes = t2s_max_phrase_bytes;
                layout.conv_pool_bytes = string_pool_bytes;
            }
        }

        // 9. EMOJ (optional)
        if let Some(sec) = find_section(b"EMOJ") {
            if sec.size >= EMOJ_HEADER_SIZE {
                let entry_count = read_u32_le(base, sec.offset);
                let string_pool_bytes = read_u32_le(base, sec.offset + 4);
                let mut off = EMOJ_HEADER_SIZE;
                let ent_bytes = (entry_count as usize).checked_mul(EMOJ_ENTRY_SIZE)?;
                if !span_fits(off, ent_bytes, sec.size) {
                    return None;
                }
                layout.emoj_entries_off = sec.offset + off;
                off += ent_bytes;
                if !span_fits(off, string_pool_bytes as usize, sec.size) {
                    return None;
                }
                layout.emoj_pool_off = sec.offset + off;
                layout.emoj_count = entry_count;
                layout.emoj_pool_bytes = string_pool_bytes;
            }
        }

        // 10. LATN (optional)
        if let Some(sec) = find_section(b"LATN") {
            if sec.size >= LATN_HEADER_SIZE {
                let entry_count = read_u32_le(base, sec.offset);
                let string_pool_bytes = read_u32_le(base, sec.offset + 4);
                let mut off = LATN_HEADER_SIZE;
                let ent_bytes = (entry_count as usize).checked_mul(LATN_ENTRY_SIZE)?;
                if !span_fits(off, ent_bytes, sec.size) {
                    return None;
                }
                layout.latn_entries_off = sec.offset + off;
                off += ent_bytes;
                if !span_fits(off, string_pool_bytes as usize, sec.size) {
                    return None;
                }
                layout.latn_pool_off = sec.offset + off;
                layout.latn_count = entry_count;
                layout.latn_pool_bytes = string_pool_bytes;
            }
        }

        layout.valid = true;
        Some(layout)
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
        let mut lo = 1u32;
        let mut hi = self.layout.syl_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.syllable_bytes(mid) < norm_b {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < self.layout.syl_count && self.syllable_bytes(lo) == norm_b {
            lo as u16
        } else {
            0
        }
    }

    /// Returns contiguous `[lo, hi]` inclusive range of SyllableIds starting with `prefix` (or `(1, 0)` if empty).
    pub fn syllable_prefix_range(&self, prefix: &str) -> (u16, u16) {
        if !self.valid() || prefix.is_empty() || prefix.len() > 7 {
            return (1, 0);
        }
        let norm = normalize_syllable_alias(prefix);
        let norm_b = norm.as_bytes();
        if norm_b.is_empty() {
            return (1, 0);
        }
        let mut lo = 1u32;
        let mut hi = self.layout.syl_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.syllable_bytes(mid) < norm_b {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let start = lo;
        let mut upper = norm_b.to_vec();
        if let Some(last) = upper.last_mut() {
            if let Some(next) = last.checked_add(1) {
                *last = next;
                lo = start;
                hi = self.layout.syl_count;
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    if self.syllable_bytes(mid) < upper.as_slice() {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
            } else {
                lo = self.layout.syl_count;
            }
        }
        if start >= lo {
            (1, 0)
        } else {
            (start as u16, (lo - 1) as u16)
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
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.char_cp_at(mid) < cp {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < count && self.char_cp_at(lo) == cp {
            Some(lo)
        } else {
            None
        }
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
        let len = (to - from) as usize;
        let mut out = Vec::with_capacity(len);
        for i in from as usize..to as usize {
            out.push(read_u16_le(data, self.layout.char_read_syls_off + i * 2));
        }
        out
    }

    pub fn char_readings(&self, cp: char) -> Vec<String> {
        let mut out = Vec::new();
        for sid in self.char_reading_ids(cp) {
            if sid > 0 && (sid as u32) < self.layout.syl_count {
                out.push(self.syllable_text(sid).to_owned());
            }
        }
        out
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
        if (char_off as usize) + (char_len as usize) > self.layout.word_total_chars as usize {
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
        if !self.valid()
            || cps.is_empty()
            || cps.len() > 4
            || self.layout.char_count == 0
            || self.layout.word_count == 0
            || self.layout.trie_node_count == 0
        {
            return u32::MAX;
        }
        let len = cps.len();
        let mut char_ids = [0u16; 4];
        let mut reading_ranges = [(0u32, 0u32); 4];
        let data = self.data();
        for i in 0..len {
            let Some(idx) = self.find_char_index(cps[i] as u32) else {
                return u32::MAX;
            };
            if idx > 0xffff {
                return u32::MAX;
            }
            let from = read_u32_le(data, self.layout.char_read_offs_off + idx * 4);
            let to = read_u32_le(data, self.layout.char_read_offs_off + (idx + 1) * 4);
            if from >= to || to > self.layout.char_read_count {
                return u32::MAX;
            }
            char_ids[i] = idx as u16;
            reading_ranges[i] = (from, to);
        }

        const MAX_DFS_STEPS: i32 = 64;
        let mut steps = 0i32;

        #[allow(clippy::too_many_arguments)]
        fn dfs(
            dict: &PinyinDict,
            char_ids: &[u16; 4],
            reading_ranges: &[(u32, u32); 4],
            len: usize,
            node_idx: u32,
            depth: usize,
            steps: &mut i32,
        ) -> u32 {
            if *steps >= MAX_DFS_STEPS {
                return u32::MAX;
            }
            let (from, to) = reading_ranges[depth];
            let data = dict.data();
            for r_i in from as usize..to as usize {
                *steps += 1;
                if *steps > MAX_DFS_STEPS {
                    return u32::MAX;
                }
                let sid = read_u16_le(data, dict.layout.char_read_syls_off + r_i * 2);
                let Some(target) = dict.trie_step(node_idx, sid) else {
                    continue;
                };
                if depth + 1 == len {
                    let mut found = u32::MAX;
                    dict.for_each_posting(target, |packed| {
                        if found != u32::MAX {
                            return;
                        }
                        let wid = posting_word_id(packed);
                        if wid >= dict.layout.word_count {
                            return;
                        }
                        let (char_off, char_len, _) = dict.word_meta(wid);
                        if char_len as usize != len
                            || (char_off as usize) + len > dict.layout.word_total_chars as usize
                        {
                            return;
                        }
                        for (k, &cid) in char_ids.iter().enumerate().take(len) {
                            let wcid = read_u16_le(
                                data,
                                dict.layout.word_chars_off + ((char_off as usize) + k) * 2,
                            );
                            if wcid != cid {
                                return;
                            }
                        }
                        found = wid;
                    });
                    if found != u32::MAX {
                        return found;
                    }
                } else if (target & TRIE_LEAF_BIT) == 0 {
                    let wid = dfs(dict, char_ids, reading_ranges, len, target, depth + 1, steps);
                    if wid != u32::MAX {
                        return wid;
                    }
                }
            }
            u32::MAX
        }

        dfs(self, &char_ids, &reading_ranges, len, 0, 0, &mut steps)
    }

    /// Resolves the longest matching trailing 1..=4 Han-character word in `simplified_context`
    /// that has outgoing bigrams (stopping at whitespace/punctuation/non-Han). Returns `u32::MAX` if none matches.
    pub fn resolve_trailing_word_id(&self, simplified_context: &str) -> u32 {
        if !self.valid() || simplified_context.is_empty() || self.layout.bigr_count == 0 {
            return u32::MAX;
        }
        // Slice up to the last 32 bytes cleanly at a UTF-8 char boundary (4 Han chars <= 16 bytes).
        let mut start = simplified_context.len().saturating_sub(32);
        while start < simplified_context.len() && !simplified_context.is_char_boundary(start) {
            start += 1;
        }
        let tail = &simplified_context[start..];
        let mut trailing = ['\0'; 4];
        let mut count = 0usize;
        for ch in tail.chars().rev() {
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
            let wid = self.find_word_id(&trailing[count - len..count]);
            if wid != u32::MAX {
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
        if child_start + child_count > self.layout.trie_edge_count as usize {
            return None;
        }
        let data = self.data();
        let mut lo = 0usize;
        let mut hi = child_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let cur = read_u16_le(data, self.layout.trie_edge_syl_off + (child_start + mid) * 2);
            if cur < syl_id {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < child_count
            && read_u16_le(data, self.layout.trie_edge_syl_off + (child_start + lo) * 2) == syl_id
        {
            Some(read_u32_le(
                data,
                self.layout.trie_edge_target_off + (child_start + lo) * 4,
            ))
        } else {
            None
        }
    }

    /// Iterates all children of internal `node_idx` whose `syl_id` is in `[lo_syl, hi_syl]`.
    pub fn trie_range<F: FnMut(u16, u32)>(&self, node_idx: u32, lo_syl: u16, hi_syl: u16, mut f: F) {
        if !self.valid() || node_idx >= self.layout.trie_node_count || lo_syl > hi_syl {
            return;
        }
        let (child_start, _, child_count, _) = self.trie_node(node_idx);
        let child_start = child_start as usize;
        let child_count = child_count as usize;
        if child_start + child_count > self.layout.trie_edge_count as usize {
            return;
        }
        let data = self.data();
        let mut lo = 0usize;
        let mut hi = child_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let cur = read_u16_le(data, self.layout.trie_edge_syl_off + (child_start + mid) * 2);
            if cur < lo_syl {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        for i in lo..child_count {
            let cur = read_u16_le(data, self.layout.trie_edge_syl_off + (child_start + i) * 2);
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
            if pidx >= self.layout.posting_count as usize {
                return (0, 0);
            }
            return (pidx, 1);
        }
        if target >= self.layout.trie_node_count {
            return (0, 0);
        }
        let (_, post_start, _, post_count) = self.trie_node(target);
        let start = post_start as usize;
        let count = post_count as usize;
        if start + count > self.layout.posting_count as usize {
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
        let mut out = Vec::with_capacity(count);
        for i in start..start + count {
            out.push(read_u32_le(data, self.layout.postings_off + i * 4));
        }
        out
    }

    // --- ABBR ---

    pub fn abbr_lookup_range(&self, abbr_key: u32) -> (usize, usize) {
        if !self.valid() || self.layout.abbr_count == 0 {
            return (0, 0);
        }
        let data = self.data();
        let count = self.layout.abbr_count as usize;
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let k = read_u32_le(data, self.layout.abbr_entries_off + mid * ABBR_ENTRY_SIZE);
            if k < abbr_key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= count {
            return (0, 0);
        }
        let off = self.layout.abbr_entries_off + lo * ABBR_ENTRY_SIZE;
        if read_u32_le(data, off) != abbr_key {
            return (0, 0);
        }
        let ref_start = read_u32_le(data, off + 4) as usize;
        let ref_count = read_u32_le(data, off + 8) as usize;
        if ref_start + ref_count > self.layout.abbr_word_count as usize {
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
        let mut out = Vec::with_capacity(count);
        for i in start..start + count {
            out.push(read_u32_le(data, self.layout.abbr_words_off + i * 4));
        }
        out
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
        let mut lo = from;
        let mut hi = to;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let entry = read_u32_le(data, self.layout.bigr_entries_off + (mid as usize) * 4);
            let wid = entry & 0x000f_ffff;
            if wid < next_word_id {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < to {
            let entry = read_u32_le(data, self.layout.bigr_entries_off + (lo as usize) * 4);
            if (entry & 0x000f_ffff) == next_word_id {
                return Some(-((entry >> 20) as f32) / 64.0);
            }
        }
        None
    }

    // --- CONV (OpenCC s2t & t2s) ---

    fn convert_opencc(
        &self,
        s: &str,
        chars_off: usize,
        char_count: u32,
        phrases_off: usize,
        phrase_count: u32,
        max_phrase_bytes: u32,
    ) -> String {
        if !self.valid() || s.is_empty() || (char_count == 0 && phrase_count == 0) {
            return s.to_owned();
        }
        let data = self.data();
        let pool_off = self.layout.conv_pool_off;
        let pool_bytes = self.layout.conv_pool_bytes as usize;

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
                if key_off + key_len > pool_bytes {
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
                if key_off + key_len <= pool_bytes
                    && val_off + val_len <= pool_bytes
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

        // Precompute UTF-8 codepoint byte boundaries via char_indices() — never slices mid-codepoint.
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
                let mut max_end = i + 1;
                while max_end < n_chars && (bounds[max_end + 1] - bounds[i]) <= max_bytes {
                    max_end += 1;
                }
                for j in (i + 2..=max_end).rev() {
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

    pub fn to_traditional(&self, s: &str) -> String {
        self.convert_opencc(
            s,
            self.layout.s2t_chars_off,
            self.layout.s2t_char_count,
            self.layout.s2t_phrases_off,
            self.layout.s2t_phrase_count,
            self.layout.s2t_max_phrase_bytes,
        )
    }

    pub fn to_simplified(&self, s: &str) -> String {
        self.convert_opencc(
            s,
            self.layout.t2s_chars_off,
            self.layout.t2s_char_count,
            self.layout.t2s_phrases_off,
            self.layout.t2s_phrase_count,
            self.layout.t2s_max_phrase_bytes,
        )
    }

    // --- EMOJ ---

    pub fn lookup_emoji(&self, han_word: &str) -> Vec<String> {
        let mut out = Vec::new();
        if !self.valid() || self.layout.emoj_count == 0 || han_word.is_empty() {
            return out;
        }
        let data = self.data();
        let pool_off = self.layout.emoj_pool_off;
        let pool_bytes = self.layout.emoj_pool_bytes as usize;
        let key = han_word.as_bytes();
        let count = self.layout.emoj_count as usize;
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let off = self.layout.emoj_entries_off + mid * EMOJ_ENTRY_SIZE;
            let key_off = read_u32_le(data, off) as usize;
            let key_len = read_u16_le(data, off + 8) as usize;
            if key_off + key_len > pool_bytes {
                return out;
            }
            if &data[pool_off + key_off..pool_off + key_off + key_len] < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= count {
            return out;
        }
        let off = self.layout.emoj_entries_off + lo * EMOJ_ENTRY_SIZE;
        let key_off = read_u32_le(data, off) as usize;
        let val_off = read_u32_le(data, off + 4) as usize;
        let key_len = read_u16_le(data, off + 8) as usize;
        let val_len = read_u16_le(data, off + 10) as usize;
        if key_off + key_len > pool_bytes || val_off + val_len > pool_bytes {
            return out;
        }
        if &data[pool_off + key_off..pool_off + key_off + key_len] != key {
            return out;
        }
        let val = &data[pool_off + val_off..pool_off + val_off + val_len];
        for part in val.split(|&b| b == 0x1f) {
            if !part.is_empty() {
                if let Ok(s) = std::str::from_utf8(part) {
                    out.push(s.to_owned());
                }
            }
        }
        out
    }

    // --- LATN ---

    pub fn lookup_latin(&self, lower_ascii: &str) -> Vec<LatinMatch<'_>> {
        let mut out = Vec::new();
        if !self.valid() || self.layout.latn_count == 0 || lower_ascii.is_empty() {
            return out;
        }
        let data = self.data();
        let pool_off = self.layout.latn_pool_off;
        let pool_bytes = self.layout.latn_pool_bytes as usize;
        let key = lower_ascii.as_bytes();
        let count = self.layout.latn_count as usize;
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let off = self.layout.latn_entries_off + mid * LATN_ENTRY_SIZE;
            let key_off = read_u32_le(data, off) as usize;
            let key_len = read_u16_le(data, off + 8) as usize;
            if key_off + key_len > pool_bytes {
                return out;
            }
            if &data[pool_off + key_off..pool_off + key_off + key_len] < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        for i in lo..count {
            let off = self.layout.latn_entries_off + i * LATN_ENTRY_SIZE;
            let key_off = read_u32_le(data, off) as usize;
            let val_off = read_u32_le(data, off + 4) as usize;
            let key_len = read_u16_le(data, off + 8) as usize;
            let val_len = read_u16_le(data, off + 10) as usize;
            if key_off + key_len > pool_bytes || val_off + val_len > pool_bytes {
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
