// SebType core: mmapped binary Japanese lexicon reader (ja.dict, SBJA v1).
// Zero external dependencies, alignment-safe zero-copy byte-slice parsing. Apache-2.0, SebType.

use std::path::Path;
use std::sync::OnceLock;

use sebtype_core::mmap::MappedFile;

// --- Constants matching SBJA v1 on-disk layout ---

pub const JA_DICT_VERSION: u32 = 1;
pub const TRIE_LEAF_BIT: u32 = 0x8000_0000;
pub const SURF_EQ_READING: u32 = 0x8000_0000;
pub const SURF_EQ_KATAKANA: u32 = 0x4000_0000;
pub const SURF_OFF_MASK: u32 = 0x3FFF_FFFF;
pub const CONN_INVALID_BYTE: u8 = 255;
pub const CONN_INVALID_COST: i32 = 30000;

const HEADER_SIZE: usize = 24;
const SECTION_DESC_SIZE: usize = 16;
const TRIE_HEADER_SIZE: usize = 16;
const TRIE_NODE_SIZE: usize = 12;
const ENTR_HEADER_SIZE: usize = 16;
const JA_ENTRY_SIZE: usize = 12;
const CONN_HEADER_SIZE: usize = 32;
const BIGR_HEADER_SIZE: usize = 16;
const BIGR_PREV_SIZE: usize = 12;
const BIGR_TARGET_SIZE: usize = 8;
const BNDS_HEADER_SIZE: usize = 16;
const SUFX_HEADER_SIZE: usize = 16;
const SUFX_ENTRY_SIZE: usize = 20;
const RCOR_HEADER_SIZE: usize = 16;
const RCOR_ENTRY_SIZE: usize = 20;
const ROMA_HEADER_SIZE: usize = 16;
const ROMA_RULE_SIZE: usize = 16;
const SKNJ_HEADER_SIZE: usize = 16;
const SKNJ_READING_SIZE: usize = 12;
const SKNJ_VARIANT_SIZE: usize = 12;
const SYMB_HEADER_SIZE: usize = 16;
const SYMB_ENTRY_SIZE: usize = 20;
const USRP_HEADER_SIZE: usize = 16;
const USRP_ENTRY_SIZE: usize = 8;

// --- UTF-8 & Japanese character utilities shared across ja modules ---

pub fn append_utf8(cp: u32, out: &mut String) {
    if let Some(c) = char::from_u32(cp) {
        out.push(c);
    }
}

pub fn next_codepoint(s: &str, pos: &mut usize) -> u32 {
    let Some(rest) = s.get(*pos..) else {
        *pos = s.len();
        return 0;
    };
    let Some(ch) = rest.chars().next() else {
        *pos = s.len();
        return 0;
    };
    *pos += ch.len_utf8();
    ch as u32
}

pub fn utf8_codepoints(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

pub fn utf8_char_count(s: &str) -> usize {
    s.chars().count()
}

pub fn utf8_byte_offset(s: &str, chars: usize) -> i32 {
    let mut pos = 0usize;
    let mut iter = s.chars();
    for _ in 0..chars {
        if let Some(ch) = iter.next() {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    pos as i32
}

#[inline]
pub fn is_hiragana(cp: u32) -> bool {
    (0x3041..=0x3096).contains(&cp)
}

#[inline]
pub fn is_katakana(cp: u32) -> bool {
    (0x30A1..=0x30F6).contains(&cp)
}

#[inline]
pub fn is_kanji(cp: u32) -> bool {
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x20000..=0x3134F).contains(&cp)
        || cp == 0x3005
}

pub fn is_katakana_text(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut has_kana = false;
    for ch in s.chars() {
        let cp = ch as u32;
        if is_katakana(cp) || (0x30F7..=0x30FA).contains(&cp) {
            has_kana = true;
        } else if matches!(cp, 0x30FB..=0x30FE) {
            // ・, ー, ヽ, ヾ
        } else {
            return false;
        }
    }
    has_kana
}

pub fn has_kana_text(s: &str) -> bool {
    s.chars().any(|ch| {
        let cp = ch as u32;
        is_hiragana(cp) || is_katakana(cp) || (0x30F7..=0x30FA).contains(&cp)
    })
}

pub fn hiragana_to_katakana(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mut cp = ch as u32;
        if (0x3041..=0x3096).contains(&cp) {
            cp += 0x60;
        }
        append_utf8(cp, &mut out);
    }
    out
}

pub fn katakana_to_hiragana(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mut cp = ch as u32;
        if (0x30A1..=0x30F6).contains(&cp) {
            cp -= 0x60;
        }
        append_utf8(cp, &mut out);
    }
    out
}

pub fn to_half_width_katakana(s: &str) -> String {
    const HALF: [&str; 86] = [
        "ｧ", "ｱ", "ｨ", "ｲ", "ｩ", "ｳ", "ｪ", "ｴ", "ｫ", "ｵ", // ァ-オ
        "ｶ", "ｶﾞ", "ｷ", "ｷﾞ", "ｸ", "ｸﾞ", "ｹ", "ｹﾞ", "ｺ", "ｺﾞ", // カ-ゴ
        "ｻ", "ｻﾞ", "ｼ", "ｼﾞ", "ｽ", "ｽﾞ", "ｾ", "ｾﾞ", "ｿ", "ｿﾞ", // サ-ゾ
        "ﾀ", "ﾀﾞ", "ﾁ", "ﾁﾞ", "ｯ", "ﾂ", "ﾂﾞ", "ﾃ", "ﾃﾞ", "ﾄ", "ﾄﾞ", // タ-ド
        "ﾅ", "ﾆ", "ﾇ", "ﾈ", "ﾉ", // ナ-ノ
        "ﾊ", "ﾊﾞ", "ﾊﾟ", "ﾋ", "ﾋﾞ", "ﾋﾟ", "ﾌ", "ﾌﾞ", "ﾌﾟ", // ハ-プ
        "ﾍ", "ﾍﾞ", "ﾍﾟ", "ﾎ", "ﾎﾞ", "ﾎﾟ", // ヘ-ポ
        "ﾏ", "ﾐ", "ﾑ", "ﾒ", "ﾓ", // マ-モ
        "ｬ", "ﾔ", "ｭ", "ﾕ", "ｮ", "ﾖ", // ャ-ヨ
        "ﾗ", "ﾘ", "ﾙ", "ﾚ", "ﾛ", // ラ-ロ
        "ﾜ", "ﾜ", "ｲ", "ｴ", "ｦ", "ﾝ", // ヮ-ン
        "ｳﾞ", "ｶ", "ｹ", // ヴ ヵ ヶ
    ];
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mut cp = ch as u32;
        if (0x3041..=0x3096).contains(&cp) {
            cp += 0x60;
        }
        if (0x30A1..=0x30F6).contains(&cp) {
            out.push_str(HALF[(cp - 0x30A1) as usize]);
        } else if cp == 0x30FC {
            out.push('ｰ');
        } else if cp == 0x3001 {
            out.push('､');
        } else if cp == 0x3002 {
            out.push('｡');
        } else if cp == 0x300C {
            out.push('｢');
        } else if cp == 0x300D {
            out.push('｣');
        } else if cp == 0x30FB {
            out.push('･');
        } else if cp == 0x3000 {
            out.push(' ');
        } else if (0xFF01..=0xFF5E).contains(&cp) {
            out.push((cp - 0xFF01 + 0x21) as u8 as char);
        } else {
            append_utf8(cp, &mut out);
        }
    }
    out
}

pub fn to_full_width_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for ch in s.chars() {
        let cp = ch as u32;
        if cp == ' ' as u32 {
            append_utf8(0x3000, &mut out);
        } else if (0x21..=0x7E).contains(&cp) {
            append_utf8(cp - 0x21 + 0xFF01, &mut out);
        } else {
            append_utf8(cp, &mut out);
        }
    }
    out
}

pub fn to_half_width_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
        if cp == 0x3000 {
            out.push(' ');
        } else if (0xFF01..=0xFF5E).contains(&cp) {
            out.push((cp - 0xFF01 + 0x21) as u8 as char);
        } else {
            append_utf8(cp, &mut out);
        }
    }
    out
}

pub fn char_to_kana_id(mut cp: u32) -> u8 {
    if (0x30A1..=0x30F6).contains(&cp) {
        cp -= 0x60;
    }
    if (0x3041..=0x3096).contains(&cp) {
        return ((cp - 0x3041) + 1) as u8;
    }
    match cp {
        0x30FC => 87,
        0x30FB => 88,
        0x3001 => 89,
        0x3002 => 90,
        0x300C => 91,
        0x300D => 92,
        0x301C => 93,
        0xFF01 => 94,
        0xFF1F => 95,
        0x3005 => 96,
        0x20..=0x7E => {
            if (b'A' as u32..=b'Z' as u32).contains(&cp) {
                cp += 32;
            }
            (97 + (cp - 0x20)) as u8
        }
        _ => 0,
    }
}

pub fn encode_reading(reading: &str, out: &mut Vec<u8>) -> bool {
    out.clear();
    if reading.is_empty() {
        return false;
    }
    out.reserve(reading.len());
    for ch in reading.chars() {
        let kid = char_to_kana_id(ch as u32);
        if kid == 0 {
            return false;
        }
        out.push(kid);
    }
    !out.is_empty()
}

// --- IEEE CRC-32 ---

fn crc32_table() -> &'static [u32; 256] {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for i in 0..256u32 {
            let mut c = i;
            for _ in 0..8 {
                c = if (c & 1) != 0 {
                    0xEDB8_8320u32 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            t[i as usize] = c;
        }
        t
    })
}

pub fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let table = crc32_table();
    let mut c = crc ^ 0xFFFF_FFFFu32;
    for &b in data {
        c = table[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFFu32
}

pub fn crc32(data: &[u8]) -> u32 {
    crc32_update(0, data)
}

// --- Safe little-endian byte readers ---

#[inline]
fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn read_i16(b: &[u8], off: usize) -> i16 {
    i16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

// --- View / Value structs returned by JaDict ---

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JaEntry {
    pub surf_off: u32,
    pub surf_len: u16,
    pub lid: u16,
    pub rid: u16,
    pub cost: i16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BigrTarget {
    pub next_entry_id: u32,
    pub cost_delta: i16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RomaRuleView<'a> {
    pub input: &'a str,
    pub output: &'a str,
    pub next: &'a str,
    pub desktop_only: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SufxView<'a> {
    pub reading: &'a str,
    pub surface: &'a str,
    pub lid: u16,
    pub rid: u16,
    pub cost: i16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RcorView<'a> {
    pub error_reading: &'a str,
    pub correct_reading: &'a str,
    pub word: &'a str,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SymbView<'a> {
    pub value: &'a str,
    pub desc: &'a str,
    pub kind: u8,
    pub cursor_offset: i8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserPosInfo {
    pub lid: u16,
    pub rid: u16,
    pub cost: i16,
}

impl Default for UserPosInfo {
    fn default() -> Self {
        Self {
            lid: 1,
            rid: 1,
            cost: 2500,
        }
    }
}

/// Iterator / lightweight view over postings for a trie target.
pub enum Postings<'a> {
    Empty,
    Single(u32),
    Slice { bytes: &'a [u8], count: usize },
}

impl<'a> Postings<'a> {
    #[inline]
    pub fn is_empty(&self) -> bool {
        match self {
            Postings::Empty => true,
            Postings::Single(_) => false,
            Postings::Slice { count, .. } => *count == 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match self {
            Postings::Empty => 0,
            Postings::Single(_) => 1,
            Postings::Slice { count, .. } => *count,
        }
    }

    #[inline]
    pub fn get(&self, idx: usize) -> Option<u32> {
        match self {
            Postings::Empty => None,
            Postings::Single(v) => (idx == 0).then_some(*v),
            Postings::Slice { bytes, count } => {
                if idx < *count {
                    Some(read_u32(bytes, idx * 4))
                } else {
                    None
                }
            }
        }
    }

    pub fn iter(&self) -> PostingsIter<'a> {
        PostingsIter {
            postings: match self {
                Postings::Empty => Postings::Empty,
                Postings::Single(v) => Postings::Single(*v),
                Postings::Slice { bytes, count } => Postings::Slice {
                    bytes,
                    count: *count,
                },
            },
            idx: 0,
        }
    }
}

pub struct PostingsIter<'a> {
    postings: Postings<'a>,
    idx: usize,
}

impl<'a> Iterator for PostingsIter<'a> {
    type Item = u32;
    #[inline]
    fn next(&mut self) -> Option<u32> {
        let v = self.postings.get(self.idx)?;
        self.idx += 1;
        Some(v)
    }
}

/// Lightweight zero-copy view over a contiguous `BIGR` target slice.
#[derive(Clone, Copy)]
pub struct BigramSlice<'a> {
    bytes: &'a [u8],
    count: usize,
}

impl<'a> BigramSlice<'a> {
    pub const EMPTY: Self = Self {
        bytes: &[],
        count: 0,
    };

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.count
    }

    #[inline]
    pub fn get(&self, idx: usize) -> BigrTarget {
        let off = idx * BIGR_TARGET_SIZE;
        BigrTarget {
            next_entry_id: read_u32(self.bytes, off),
            cost_delta: read_i16(self.bytes, off + 4),
        }
    }

    pub fn lookup_delta(&self, next_entry_id: u32) -> i32 {
        if self.count == 0 || next_entry_id == u32::MAX {
            return 0;
        }
        let mut lo = 0usize;
        let mut hi = self.count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let nid = read_u32(self.bytes, mid * BIGR_TARGET_SIZE);
            if nid < next_entry_id {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < self.count && read_u32(self.bytes, lo * BIGR_TARGET_SIZE) == next_entry_id {
            read_i16(self.bytes, lo * BIGR_TARGET_SIZE + 4) as i32
        } else {
            0
        }
    }

    pub fn iter(&self) -> BigramSliceIter<'a> {
        BigramSliceIter {
            slice: *self,
            idx: 0,
        }
    }
}

pub struct BigramSliceIter<'a> {
    slice: BigramSlice<'a>,
    idx: usize,
}

impl<'a> Iterator for BigramSliceIter<'a> {
    type Item = BigrTarget;
    #[inline]
    fn next(&mut self) -> Option<BigrTarget> {
        if self.idx >= self.slice.count {
            return None;
        }
        let v = self.slice.get(self.idx);
        self.idx += 1;
        Some(v)
    }
}

#[derive(Default)]
struct ParsedSections {
    // TRIE + POST
    trie_nodes_off: usize,
    trie_edge_target_off: usize,
    trie_edge_key_off: usize,
    trie_node_count: u32,
    trie_edge_count: u32,
    postings_off: usize,
    posting_count: u32,

    // ENTR + STRP
    entries_off: usize,
    entry_count: u32,
    str_pool_off: usize,
    str_pool_bytes: u32,

    // CONN
    conn_pos_count: u32,
    conn_words_per_row: u32,
    conn_blocks_per_row: u32,
    conn_non_mode_count: u32,
    conn_resolution: u32,
    conn_row_mode_off: usize,
    conn_row_val_start_off: usize,
    conn_row_block_rank_off: usize,
    conn_bits_off: usize,
    conn_values_off: usize,

    // BIGR
    bigr_prevs_off: usize,
    bigr_targets_off: usize,
    bigr_prev_count: u32,
    bigr_count: u32,

    // BNDS
    bnds_pos_count: u32,
    bnds_r_classes: u32,
    bnds_l_classes: u32,
    bnds_bit_bytes: u32,
    bnds_prefix_pen_off: usize,
    bnds_suffix_pen_off: usize,
    bnds_rid_map_off: usize,
    bnds_lid_map_off: usize,
    bnds_bits_off: usize,

    // SUFX
    sufx_entries_off: usize,
    sufx_pool_off: usize,
    sufx_count: u32,
    sufx_pool_bytes: u32,

    // RCOR
    rcor_entries_off: usize,
    rcor_pool_off: usize,
    rcor_count: u32,
    rcor_pool_bytes: u32,

    // ROMA
    roma_rules_off: usize,
    roma_pool_off: usize,
    roma_count: u32,
    roma_pool_bytes: u32,

    // SKNJ
    sknj_readings_off: usize,
    sknj_variants_off: usize,
    sknj_pool_off: usize,
    sknj_reading_count: u32,
    sknj_variant_count: u32,
    sknj_pool_bytes: u32,

    // SYMB
    symb_entries_off: usize,
    symb_pool_off: usize,
    symb_count: u32,
    symb_pool_bytes: u32,

    // USRP
    usrp_entries_off: usize,
    usrp_count: u32,
}

pub struct JaDict {
    mapping: Option<MappedFile>,
    sec: ParsedSections,
    valid: bool,
}

impl Default for JaDict {
    fn default() -> Self {
        Self::new()
    }
}

impl JaDict {
    pub fn new() -> Self {
        Self {
            mapping: None,
            sec: ParsedSections::default(),
            valid: false,
        }
    }

    pub fn open_file(&mut self, path: impl AsRef<Path>, offset: i64, length: i64) -> bool {
        self.close();
        let path = path.as_ref();
        if path.as_os_str().is_empty() || offset < 0 || length < 0 {
            return false;
        }
        // SAFETY: `ja.dict` and read-only APK/container assets are immutable while mapped.
        let Some(mapping) = (unsafe { MappedFile::open_region(path, offset, length) }) else {
            return false;
        };
        let Some(sec) = Self::parse_mapped(mapping.as_slice()) else {
            return false;
        };
        self.mapping = Some(mapping);
        self.sec = sec;
        self.valid = true;
        true
    }

    pub fn open_buffer(&mut self, bytes: Vec<u8>) -> bool {
        self.close();
        if bytes.is_empty() {
            return false;
        }
        let mapping = MappedFile::from_vec(bytes);
        let Some(sec) = Self::parse_mapped(mapping.as_slice()) else {
            return false;
        };
        self.mapping = Some(mapping);
        self.sec = sec;
        self.valid = true;
        true
    }

    pub fn close(&mut self) {
        self.valid = false;
        self.mapping = None;
        self.sec = ParsedSections::default();
    }

    #[inline]
    pub fn valid(&self) -> bool {
        self.valid
    }

    #[inline]
    pub fn is_mmapped(&self) -> bool {
        self.valid && self.mapping.as_ref().is_some_and(MappedFile::is_mmapped)
    }

    #[inline]
    fn bytes(&self) -> &[u8] {
        self.mapping.as_ref().map_or(&[], MappedFile::as_slice)
    }

    pub fn verify_checksum(&self) -> bool {
        Self::verify_checksum_slice(self.bytes())
    }

    fn verify_checksum_slice(data: &[u8]) -> bool {
        if data.len() < HEADER_SIZE {
            return false;
        }
        let file_size = read_u32(data, 12) as usize;
        if file_size != data.len() {
            return false;
        }
        let expected_crc = read_u32(data, 16);
        let mut hdr_copy = [0u8; HEADER_SIZE];
        hdr_copy.copy_from_slice(&data[..HEADER_SIZE]);
        hdr_copy[16..20].fill(0);
        let mut c = crc32_update(0, &hdr_copy);
        c = crc32_update(c, &data[HEADER_SIZE..]);
        c == expected_crc
    }

    /// Touches every 4 KB page of the mapped dictionary to eliminate cold page-fault spikes.
    pub fn warm(&self) {
        if !self.valid {
            return;
        }
        let data = self.bytes();
        let mut sink = 0u8;
        let mut off = 0usize;
        while off < data.len() {
            sink ^= data[off];
            off += 4096;
        }
        std::hint::black_box(sink);
    }

    fn parse_mapped(data: &[u8]) -> Option<ParsedSections> {
        let size = data.len();
        if size < HEADER_SIZE {
            return None;
        }
        if &data[0..4] != b"SBJA" {
            return None;
        }
        let version = read_u32(data, 4);
        if version != JA_DICT_VERSION {
            return None;
        }
        let file_size = read_u32(data, 12) as usize;
        if file_size != size {
            return None;
        }
        let section_count = read_u32(data, 20);
        if section_count > 64 {
            return None;
        }
        let table_end =
            HEADER_SIZE.checked_add((section_count as usize).checked_mul(SECTION_DESC_SIZE)?)?;
        if table_end > size {
            return None;
        }

        let mut sec = ParsedSections {
            conn_resolution: 64,
            ..Default::default()
        };
        let mut has_trie = false;
        let mut has_post = false;
        let mut has_entr = false;
        let mut has_strp = false;

        for i in 0..section_count as usize {
            let desc_off = HEADER_SIZE + i * SECTION_DESC_SIZE;
            let tag = &data[desc_off..desc_off + 4];
            let sec_off = read_u32(data, desc_off + 4) as usize;
            let sec_size = read_u32(data, desc_off + 8) as usize;
            if !sec_off.is_multiple_of(8) {
                return None;
            }
            if sec_off > size || sec_size > size - sec_off {
                return None;
            }
            let s = &data[sec_off..sec_off + sec_size];

            match tag {
                b"TRIE" => {
                    if sec_size < TRIE_HEADER_SIZE {
                        return None;
                    }
                    let node_count = read_u32(s, 0);
                    let edge_count = read_u32(s, 4);
                    let nodes_off = TRIE_HEADER_SIZE;
                    let nodes_bytes = (node_count as usize).checked_mul(TRIE_NODE_SIZE)?;
                    let targets_off = nodes_off.checked_add(nodes_bytes)?;
                    let targets_bytes = (edge_count as usize).checked_mul(4)?;
                    let keys_off = targets_off.checked_add(targets_bytes)?;
                    let keys_end = keys_off.checked_add(edge_count as usize)?;
                    if keys_end > sec_size {
                        return None;
                    }
                    sec.trie_node_count = node_count;
                    sec.trie_edge_count = edge_count;
                    sec.trie_nodes_off = sec_off + nodes_off;
                    sec.trie_edge_target_off = sec_off + targets_off;
                    sec.trie_edge_key_off = sec_off + keys_off;
                    has_trie = true;
                }
                b"POST" => {
                    if !sec_size.is_multiple_of(4) {
                        return None;
                    }
                    sec.posting_count = u32::try_from(sec_size / 4).ok()?;
                    sec.postings_off = sec_off;
                    has_post = true;
                }
                b"ENTR" => {
                    if sec_size < ENTR_HEADER_SIZE {
                        return None;
                    }
                    let entry_count = read_u32(s, 0);
                    let bytes = (entry_count as usize).checked_mul(JA_ENTRY_SIZE)?;
                    if ENTR_HEADER_SIZE.checked_add(bytes)? > sec_size {
                        return None;
                    }
                    sec.entry_count = entry_count;
                    sec.entries_off = sec_off + ENTR_HEADER_SIZE;
                    has_entr = true;
                }
                b"STRP" => {
                    sec.str_pool_off = sec_off;
                    sec.str_pool_bytes = u32::try_from(sec_size).ok()?;
                    has_strp = true;
                }
                b"CONN" => {
                    if sec_size < CONN_HEADER_SIZE {
                        return None;
                    }
                    let pos_count = read_u32(s, 0);
                    let words_per_row = read_u32(s, 4);
                    let blocks_per_row = read_u32(s, 8);
                    let non_mode_count = read_u32(s, 12);
                    let resolution = read_u32(s, 16);
                    if pos_count == 0 || resolution == 0 {
                        return None;
                    }
                    let want_words = pos_count.checked_add(63)? / 64;
                    let want_blocks = want_words.checked_add(3)? / 4;
                    if words_per_row != want_words || blocks_per_row != want_blocks {
                        return None;
                    }
                    let mut off = CONN_HEADER_SIZE;
                    let mode_bytes = (pos_count as usize).checked_mul(2)?;
                    let start_bytes = (pos_count as usize).checked_mul(4)?;
                    let rank_bytes = (pos_count as usize)
                        .checked_mul(blocks_per_row as usize)?
                        .checked_mul(2)?;
                    if off.checked_add(mode_bytes)? > sec_size {
                        return None;
                    }
                    sec.conn_row_mode_off = sec_off + off;
                    off += mode_bytes;
                    if off.checked_add(start_bytes)? > sec_size {
                        return None;
                    }
                    sec.conn_row_val_start_off = sec_off + off;
                    off += start_bytes;
                    if off.checked_add(rank_bytes)? > sec_size {
                        return None;
                    }
                    sec.conn_row_block_rank_off = sec_off + off;
                    off += rank_bytes;
                    if !off.is_multiple_of(8) {
                        off = off.checked_add(8 - (off % 8))?;
                    }
                    let bits_bytes = (pos_count as usize)
                        .checked_mul(words_per_row as usize)?
                        .checked_mul(8)?;
                    if off.checked_add(bits_bytes)? > sec_size {
                        return None;
                    }
                    sec.conn_bits_off = sec_off + off;
                    off += bits_bytes;
                    if off.checked_add(non_mode_count as usize)? > sec_size {
                        return None;
                    }
                    sec.conn_values_off = sec_off + off;
                    sec.conn_pos_count = pos_count;
                    sec.conn_words_per_row = words_per_row;
                    sec.conn_blocks_per_row = blocks_per_row;
                    sec.conn_non_mode_count = non_mode_count;
                    sec.conn_resolution = resolution;
                }
                b"BIGR" => {
                    if sec_size < BIGR_HEADER_SIZE {
                        return None;
                    }
                    let prev_key_count = read_u32(s, 0);
                    let bigram_count = read_u32(s, 4);
                    let idx_bytes = (prev_key_count as usize).checked_mul(BIGR_PREV_SIZE)?;
                    let tgt_bytes = (bigram_count as usize).checked_mul(BIGR_TARGET_SIZE)?;
                    if BIGR_HEADER_SIZE
                        .checked_add(idx_bytes)?
                        .checked_add(tgt_bytes)?
                        > sec_size
                    {
                        return None;
                    }
                    sec.bigr_prev_count = prev_key_count;
                    sec.bigr_count = bigram_count;
                    sec.bigr_prevs_off = sec_off + BIGR_HEADER_SIZE;
                    sec.bigr_targets_off = sec_off + BIGR_HEADER_SIZE + idx_bytes;
                }
                b"BNDS" => {
                    if sec_size < BNDS_HEADER_SIZE {
                        return None;
                    }
                    let pos_count = read_u32(s, 0);
                    let r_class_count = read_u32(s, 4);
                    let l_class_count = read_u32(s, 8);
                    let bitset_bytes = read_u32(s, 12);
                    let pos_u16 = (pos_count as usize).checked_mul(2)?;
                    let tables_bytes = pos_u16.checked_mul(4)?;
                    if BNDS_HEADER_SIZE
                        .checked_add(tables_bytes)?
                        .checked_add(bitset_bytes as usize)?
                        > sec_size
                    {
                        return None;
                    }
                    let need_bits = (r_class_count as usize).checked_mul(l_class_count as usize)?;
                    if need_bits.checked_add(7)? / 8 > bitset_bytes as usize {
                        return None;
                    }
                    let mut off = BNDS_HEADER_SIZE;
                    sec.bnds_prefix_pen_off = sec_off + off;
                    off += pos_u16;
                    sec.bnds_suffix_pen_off = sec_off + off;
                    off += pos_u16;
                    sec.bnds_rid_map_off = sec_off + off;
                    off += pos_u16;
                    sec.bnds_lid_map_off = sec_off + off;
                    off += pos_u16;
                    sec.bnds_bits_off = sec_off + off;
                    sec.bnds_pos_count = pos_count;
                    sec.bnds_r_classes = r_class_count;
                    sec.bnds_l_classes = l_class_count;
                    sec.bnds_bit_bytes = bitset_bytes;
                }
                b"SUFX" => {
                    if sec_size < SUFX_HEADER_SIZE {
                        return None;
                    }
                    let count = read_u32(s, 0);
                    let pool_bytes = read_u32(s, 4);
                    let rec_bytes = (count as usize).checked_mul(SUFX_ENTRY_SIZE)?;
                    if SUFX_HEADER_SIZE
                        .checked_add(rec_bytes)?
                        .checked_add(pool_bytes as usize)?
                        > sec_size
                    {
                        return None;
                    }
                    sec.sufx_count = count;
                    sec.sufx_pool_bytes = pool_bytes;
                    sec.sufx_entries_off = sec_off + SUFX_HEADER_SIZE;
                    sec.sufx_pool_off = sec_off + SUFX_HEADER_SIZE + rec_bytes;
                }
                b"RCOR" => {
                    if sec_size < RCOR_HEADER_SIZE {
                        return None;
                    }
                    let count = read_u32(s, 0);
                    let pool_bytes = read_u32(s, 4);
                    let rec_bytes = (count as usize).checked_mul(RCOR_ENTRY_SIZE)?;
                    if RCOR_HEADER_SIZE
                        .checked_add(rec_bytes)?
                        .checked_add(pool_bytes as usize)?
                        > sec_size
                    {
                        return None;
                    }
                    sec.rcor_count = count;
                    sec.rcor_pool_bytes = pool_bytes;
                    sec.rcor_entries_off = sec_off + RCOR_HEADER_SIZE;
                    sec.rcor_pool_off = sec_off + RCOR_HEADER_SIZE + rec_bytes;
                }
                b"ROMA" => {
                    if sec_size < ROMA_HEADER_SIZE {
                        return None;
                    }
                    let rule_count = read_u32(s, 0);
                    let pool_bytes = read_u32(s, 4);
                    let rec_bytes = (rule_count as usize).checked_mul(ROMA_RULE_SIZE)?;
                    if ROMA_HEADER_SIZE
                        .checked_add(rec_bytes)?
                        .checked_add(pool_bytes as usize)?
                        > sec_size
                    {
                        return None;
                    }
                    sec.roma_count = rule_count;
                    sec.roma_pool_bytes = pool_bytes;
                    sec.roma_rules_off = sec_off + ROMA_HEADER_SIZE;
                    sec.roma_pool_off = sec_off + ROMA_HEADER_SIZE + rec_bytes;
                }
                b"SKNJ" => {
                    if sec_size < SKNJ_HEADER_SIZE {
                        return None;
                    }
                    let reading_count = read_u32(s, 0);
                    let variant_count = read_u32(s, 4);
                    let pool_bytes = read_u32(s, 8);
                    let r_bytes = (reading_count as usize).checked_mul(SKNJ_READING_SIZE)?;
                    let v_bytes = (variant_count as usize).checked_mul(SKNJ_VARIANT_SIZE)?;
                    if SKNJ_HEADER_SIZE
                        .checked_add(r_bytes)?
                        .checked_add(v_bytes)?
                        .checked_add(pool_bytes as usize)?
                        > sec_size
                    {
                        return None;
                    }
                    sec.sknj_reading_count = reading_count;
                    sec.sknj_variant_count = variant_count;
                    sec.sknj_pool_bytes = pool_bytes;
                    sec.sknj_readings_off = sec_off + SKNJ_HEADER_SIZE;
                    sec.sknj_variants_off = sec_off + SKNJ_HEADER_SIZE + r_bytes;
                    sec.sknj_pool_off = sec_off + SKNJ_HEADER_SIZE + r_bytes + v_bytes;
                }
                b"SYMB" => {
                    if sec_size < SYMB_HEADER_SIZE {
                        return None;
                    }
                    let count = read_u32(s, 0);
                    let pool_bytes = read_u32(s, 4);
                    let rec_bytes = (count as usize).checked_mul(SYMB_ENTRY_SIZE)?;
                    if SYMB_HEADER_SIZE
                        .checked_add(rec_bytes)?
                        .checked_add(pool_bytes as usize)?
                        > sec_size
                    {
                        return None;
                    }
                    sec.symb_count = count;
                    sec.symb_pool_bytes = pool_bytes;
                    sec.symb_entries_off = sec_off + SYMB_HEADER_SIZE;
                    sec.symb_pool_off = sec_off + SYMB_HEADER_SIZE + rec_bytes;
                }
                b"USRP" => {
                    if sec_size < USRP_HEADER_SIZE {
                        return None;
                    }
                    let count = read_u32(s, 0);
                    let rec_bytes = (count as usize).checked_mul(USRP_ENTRY_SIZE)?;
                    if USRP_HEADER_SIZE.checked_add(rec_bytes)? > sec_size {
                        return None;
                    }
                    sec.usrp_count = count;
                    sec.usrp_entries_off = sec_off + USRP_HEADER_SIZE;
                }
                _ => {}
            }
        }

        if !has_trie || !has_post || !has_entr || !has_strp || sec.trie_node_count == 0 {
            return None;
        }
        if !Self::verify_checksum_slice(data) {
            return None;
        }
        Some(sec)
    }

    // --- TRIE + POST ---

    #[inline]
    pub fn trie_node_count(&self) -> u32 {
        self.sec.trie_node_count
    }

    #[inline]
    fn trie_node_fields(&self, node_idx: u32) -> (u32, u32, u16, u16) {
        let data = self.bytes();
        let off = self.sec.trie_nodes_off + (node_idx as usize) * TRIE_NODE_SIZE;
        (
            read_u32(data, off),
            read_u32(data, off + 4),
            read_u16(data, off + 8),
            read_u16(data, off + 10),
        )
    }

    pub fn trie_step(&self, node_idx: u32, kana_id: u8) -> Option<u32> {
        if !self.valid || node_idx >= self.sec.trie_node_count {
            return None;
        }
        let (child_start, _, child_count, _) = self.trie_node_fields(node_idx);
        let cs = child_start as usize;
        let cc = child_count as usize;
        if cs.checked_add(cc)? > self.sec.trie_edge_count as usize {
            return None;
        }
        let data = self.bytes();
        let keys = &data[self.sec.trie_edge_key_off + cs..self.sec.trie_edge_key_off + cs + cc];
        let mut lo = 0usize;
        let mut hi = cc;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if keys[mid] < kana_id {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < cc && keys[lo] == kana_id {
            let target = read_u32(data, self.sec.trie_edge_target_off + (cs + lo) * 4);
            Some(target)
        } else {
            None
        }
    }

    pub fn trie_for_each_child<F: FnMut(u8, u32)>(&self, node_idx: u32, mut f: F) {
        if !self.valid || node_idx >= self.sec.trie_node_count {
            return;
        }
        let (child_start, _, child_count, _) = self.trie_node_fields(node_idx);
        let cs = child_start as usize;
        let cc = child_count as usize;
        if cs.saturating_add(cc) > self.sec.trie_edge_count as usize {
            return;
        }
        let data = self.bytes();
        for i in 0..cc {
            let kid = data[self.sec.trie_edge_key_off + cs + i];
            let target = read_u32(data, self.sec.trie_edge_target_off + (cs + i) * 4);
            f(kid, target);
        }
    }

    pub fn postings_for(&self, target: u32) -> Postings<'_> {
        if !self.valid {
            return Postings::Empty;
        }
        if (target & TRIE_LEAF_BIT) != 0 {
            let eid = target & !TRIE_LEAF_BIT;
            if eid >= self.sec.entry_count {
                return Postings::Empty;
            }
            return Postings::Single(eid);
        }
        if target >= self.sec.trie_node_count {
            return Postings::Empty;
        }
        let (_, post_start, _, post_count) = self.trie_node_fields(target);
        if post_count == 0 {
            return Postings::Empty;
        }
        let ps = post_start as usize;
        let pc = post_count as usize;
        if ps.saturating_add(pc) > self.sec.posting_count as usize {
            return Postings::Empty;
        }
        let data = self.bytes();
        let byte_off = self.sec.postings_off + ps * 4;
        Postings::Slice {
            bytes: &data[byte_off..byte_off + pc * 4],
            count: pc,
        }
    }

    // --- ENTR + STRP ---

    #[inline]
    pub fn entry_count(&self) -> u32 {
        self.sec.entry_count
    }

    #[inline]
    pub fn entry(&self, id: u32) -> JaEntry {
        debug_assert!(self.valid && id < self.sec.entry_count);
        let data = self.bytes();
        let off = self.sec.entries_off + (id as usize) * JA_ENTRY_SIZE;
        JaEntry {
            surf_off: read_u32(data, off),
            surf_len: read_u16(data, off + 4),
            lid: read_u16(data, off + 6),
            rid: read_u16(data, off + 8),
            cost: read_i16(data, off + 10),
        }
    }

    pub fn entry_surface(&self, id: u32, reading: &str) -> String {
        if !self.valid || id >= self.sec.entry_count {
            return String::new();
        }
        let e = self.entry(id);
        if (e.surf_off & SURF_EQ_READING) != 0 {
            return reading.to_owned();
        }
        if (e.surf_off & SURF_EQ_KATAKANA) != 0 {
            return hiragana_to_katakana(reading);
        }
        let off = (e.surf_off & SURF_OFF_MASK) as usize;
        let len = e.surf_len as usize;
        if off.saturating_add(len) > self.sec.str_pool_bytes as usize {
            return String::new();
        }
        let data = self.bytes();
        let slice = &data[self.sec.str_pool_off + off..self.sec.str_pool_off + off + len];
        std::str::from_utf8(slice).unwrap_or("").to_owned()
    }

    // --- CONN ---

    #[inline]
    pub fn pos_count(&self) -> u32 {
        self.sec.conn_pos_count
    }

    pub fn conn_cost(&self, rid: u16, lid: u16) -> i32 {
        if !self.valid || self.sec.conn_pos_count == 0 {
            return 0;
        }
        let rid_u = rid as u32;
        let lid_u = lid as u32;
        if rid_u >= self.sec.conn_pos_count || lid_u >= self.sec.conn_pos_count {
            return 3000;
        }
        let data = self.bytes();
        let word_idx = (lid_u >> 6) as usize;
        let bit_idx = lid_u & 63;
        let row_bits_off =
            self.sec.conn_bits_off + (rid_u as usize) * (self.sec.conn_words_per_row as usize) * 8;
        let w = read_u64(data, row_bits_off + word_idx * 8);
        if ((w >> bit_idx) & 1) == 0 {
            return read_i16(data, self.sec.conn_row_mode_off + (rid_u as usize) * 2) as i32;
        }

        let block_idx = word_idx >> 2;
        let rank_off = self.sec.conn_row_block_rank_off
            + ((rid_u as usize) * (self.sec.conn_blocks_per_row as usize) + block_idx) * 2;
        let mut rank = read_u16(data, rank_off) as u32;
        let block_word_start = block_idx << 2;
        for i in block_word_start..word_idx {
            rank += read_u64(data, row_bits_off + i * 8).count_ones();
        }
        if bit_idx > 0 {
            let mask = (1u64 << bit_idx) - 1u64;
            rank += (w & mask).count_ones();
        }
        let val_start =
            read_u32(data, self.sec.conn_row_val_start_off + (rid_u as usize) * 4) as usize;
        let val_idx = val_start + rank as usize;
        if val_idx >= self.sec.conn_non_mode_count as usize {
            return CONN_INVALID_COST;
        }
        let q = data[self.sec.conn_values_off + val_idx];
        if q == CONN_INVALID_BYTE {
            return CONN_INVALID_COST;
        }
        (q as i32) * (self.sec.conn_resolution as i32)
    }

    // --- BIGR ---

    pub fn bigram_delta(&self, prev_entry_id: u32, next_entry_id: u32) -> i32 {
        self.bigrams_for_entry(prev_entry_id)
            .lookup_delta(next_entry_id)
    }

    pub fn bigrams_for_entry(&self, prev_entry_id: u32) -> BigramSlice<'_> {
        if !self.valid || self.sec.bigr_prev_count == 0 || prev_entry_id == u32::MAX {
            return BigramSlice::EMPTY;
        }
        let data = self.bytes();
        let n = self.sec.bigr_prev_count as usize;
        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let pid = read_u32(data, self.sec.bigr_prevs_off + mid * BIGR_PREV_SIZE);
            if pid < prev_entry_id {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= n {
            return BigramSlice::EMPTY;
        }
        let off = self.sec.bigr_prevs_off + lo * BIGR_PREV_SIZE;
        if read_u32(data, off) != prev_entry_id {
            return BigramSlice::EMPTY;
        }
        let start = read_u32(data, off + 4) as usize;
        let count = read_u16(data, off + 8) as usize;
        if start.saturating_add(count) > self.sec.bigr_count as usize {
            return BigramSlice::EMPTY;
        }
        let byte_off = self.sec.bigr_targets_off + start * BIGR_TARGET_SIZE;
        BigramSlice {
            bytes: &data[byte_off..byte_off + count * BIGR_TARGET_SIZE],
            count,
        }
    }

    // --- BNDS ---

    pub fn prefix_penalty(&self, lid: u16) -> i32 {
        if !self.valid || (lid as u32) >= self.sec.bnds_pos_count {
            return 0;
        }
        read_u16(
            self.bytes(),
            self.sec.bnds_prefix_pen_off + (lid as usize) * 2,
        ) as i32
    }

    pub fn suffix_penalty(&self, rid: u16) -> i32 {
        if !self.valid || (rid as u32) >= self.sec.bnds_pos_count {
            return 0;
        }
        read_u16(
            self.bytes(),
            self.sec.bnds_suffix_pen_off + (rid as usize) * 2,
        ) as i32
    }

    pub fn is_bunsetsu_boundary(&self, rid: u16, lid: u16) -> bool {
        if rid == 0 || lid == 0 {
            return true;
        }
        if !self.valid
            || (rid as u32) >= self.sec.bnds_pos_count
            || (lid as u32) >= self.sec.bnds_pos_count
        {
            return true;
        }
        let data = self.bytes();
        let rc = read_u16(data, self.sec.bnds_rid_map_off + (rid as usize) * 2) as u32;
        let lc = read_u16(data, self.sec.bnds_lid_map_off + (lid as usize) * 2) as u32;
        if rc >= self.sec.bnds_r_classes || lc >= self.sec.bnds_l_classes {
            return true;
        }
        let bit_idx = (rc as usize) * (self.sec.bnds_l_classes as usize) + (lc as usize);
        if (bit_idx >> 3) >= self.sec.bnds_bit_bytes as usize {
            return true;
        }
        ((data[self.sec.bnds_bits_off + (bit_idx >> 3)] >> (bit_idx & 7)) & 1) != 0
    }

    // --- SUFX ---

    #[inline]
    pub fn suffix_count(&self) -> u32 {
        self.sec.sufx_count
    }

    pub fn suffix_at(&self, i: u32) -> Option<SufxView<'_>> {
        if !self.valid || i >= self.sec.sufx_count {
            return None;
        }
        let data = self.bytes();
        let off = self.sec.sufx_entries_off + (i as usize) * SUFX_ENTRY_SIZE;
        let read_off = read_u32(data, off) as usize;
        let surf_off = read_u32(data, off + 4) as usize;
        let read_len = read_u16(data, off + 8) as usize;
        let surf_len = read_u16(data, off + 10) as usize;
        let lid = read_u16(data, off + 12);
        let rid = read_u16(data, off + 14);
        let cost = read_i16(data, off + 16);
        let pool_len = self.sec.sufx_pool_bytes as usize;
        if read_off.saturating_add(read_len) > pool_len
            || surf_off.saturating_add(surf_len) > pool_len
        {
            return None;
        }
        let pool = &data[self.sec.sufx_pool_off..self.sec.sufx_pool_off + pool_len];
        let reading = std::str::from_utf8(&pool[read_off..read_off + read_len]).ok()?;
        let surface = std::str::from_utf8(&pool[surf_off..surf_off + surf_len]).ok()?;
        Some(SufxView {
            reading,
            surface,
            lid,
            rid,
            cost,
        })
    }

    // --- RCOR ---

    pub fn lookup_reading_corrections(&self, err_reading: &str) -> Vec<RcorView<'_>> {
        let mut out = Vec::new();
        if !self.valid || self.sec.rcor_count == 0 || err_reading.is_empty() {
            return out;
        }
        let data = self.bytes();
        let pool_len = self.sec.rcor_pool_bytes as usize;
        let pool = &data[self.sec.rcor_pool_off..self.sec.rcor_pool_off + pool_len];
        let n = self.sec.rcor_count as usize;
        let err_bytes = err_reading.as_bytes();

        let key_at = |idx: usize| -> &[u8] {
            let off = self.sec.rcor_entries_off + idx * RCOR_ENTRY_SIZE;
            let eo = read_u32(data, off) as usize;
            let el = read_u16(data, off + 12) as usize;
            if eo.saturating_add(el) > pool_len {
                return &[];
            }
            &pool[eo..eo + el]
        };

        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if key_at(mid) < err_bytes {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        for i in lo..n {
            let k = key_at(i);
            if k != err_bytes {
                break;
            }
            let off = self.sec.rcor_entries_off + i * RCOR_ENTRY_SIZE;
            let co = read_u32(data, off + 4) as usize;
            let wo = read_u32(data, off + 8) as usize;
            let cl = read_u16(data, off + 14) as usize;
            let wl = read_u16(data, off + 16) as usize;
            if co.saturating_add(cl) > pool_len || wo.saturating_add(wl) > pool_len {
                continue;
            }
            if let (Ok(er), Ok(cr), Ok(w)) = (
                std::str::from_utf8(k),
                std::str::from_utf8(&pool[co..co + cl]),
                std::str::from_utf8(&pool[wo..wo + wl]),
            ) {
                out.push(RcorView {
                    error_reading: er,
                    correct_reading: cr,
                    word: w,
                });
            }
        }
        out
    }

    // --- ROMA ---

    #[inline]
    pub fn roma_rule_count(&self) -> u32 {
        self.sec.roma_count
    }

    pub fn roma_rule_at(&self, i: u32) -> Option<RomaRuleView<'_>> {
        if !self.valid || i >= self.sec.roma_count {
            return None;
        }
        let data = self.bytes();
        let off = self.sec.roma_rules_off + (i as usize) * ROMA_RULE_SIZE;
        let in_off = read_u32(data, off) as usize;
        let out_off = read_u32(data, off + 4) as usize;
        let next_off = read_u32(data, off + 8) as usize;
        let in_len = data[off + 12] as usize;
        let out_len = data[off + 13] as usize;
        let next_len = data[off + 14] as usize;
        let flags = data[off + 15];
        let pool_len = self.sec.roma_pool_bytes as usize;
        if in_off.saturating_add(in_len) > pool_len
            || out_off.saturating_add(out_len) > pool_len
            || next_off.saturating_add(next_len) > pool_len
        {
            return None;
        }
        let pool = &data[self.sec.roma_pool_off..self.sec.roma_pool_off + pool_len];
        let input = std::str::from_utf8(&pool[in_off..in_off + in_len]).ok()?;
        let output = std::str::from_utf8(&pool[out_off..out_off + out_len]).ok()?;
        let next = std::str::from_utf8(&pool[next_off..next_off + next_len]).ok()?;
        Some(RomaRuleView {
            input,
            output,
            next,
            desktop_only: (flags & 1) != 0,
        })
    }

    // --- SKNJ ---

    pub fn lookup_single_kanji(&self, reading: &str) -> &str {
        if !self.valid || self.sec.sknj_reading_count == 0 || reading.is_empty() {
            return "";
        }
        let data = self.bytes();
        let pool_len = self.sec.sknj_pool_bytes as usize;
        let pool = &data[self.sec.sknj_pool_off..self.sec.sknj_pool_off + pool_len];
        let n = self.sec.sknj_reading_count as usize;
        let target = reading.as_bytes();

        let key_at = |idx: usize| -> &[u8] {
            let off = self.sec.sknj_readings_off + idx * SKNJ_READING_SIZE;
            let ro = read_u32(data, off) as usize;
            let rl = read_u16(data, off + 8) as usize;
            if ro.saturating_add(rl) > pool_len {
                return &[];
            }
            &pool[ro..ro + rl]
        };

        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if key_at(mid) < target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < n && key_at(lo) == target {
            let off = self.sec.sknj_readings_off + lo * SKNJ_READING_SIZE;
            let co = read_u32(data, off + 4) as usize;
            let cl = read_u16(data, off + 10) as usize;
            if co.saturating_add(cl) <= pool_len {
                return std::str::from_utf8(&pool[co..co + cl]).unwrap_or("");
            }
        }
        ""
    }

    pub fn lookup_variant_desc(&self, kanji: &str) -> &str {
        if !self.valid || self.sec.sknj_variant_count == 0 || kanji.is_empty() {
            return "";
        }
        let data = self.bytes();
        let pool_len = self.sec.sknj_pool_bytes as usize;
        let pool = &data[self.sec.sknj_pool_off..self.sec.sknj_pool_off + pool_len];
        let n = self.sec.sknj_variant_count as usize;
        let target = kanji.as_bytes();

        let key_at = |idx: usize| -> &[u8] {
            let off = self.sec.sknj_variants_off + idx * SKNJ_VARIANT_SIZE;
            let to = read_u32(data, off) as usize;
            let tl = read_u16(data, off + 8) as usize;
            if to.saturating_add(tl) > pool_len {
                return &[];
            }
            &pool[to..to + tl]
        };

        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if key_at(mid) < target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < n && key_at(lo) == target {
            let off = self.sec.sknj_variants_off + lo * SKNJ_VARIANT_SIZE;
            let d_off = read_u32(data, off + 4) as usize;
            let d_len = read_u16(data, off + 10) as usize;
            if d_off.saturating_add(d_len) <= pool_len {
                return std::str::from_utf8(&pool[d_off..d_off + d_len]).unwrap_or("");
            }
        }
        ""
    }

    // --- SYMB ---

    pub fn lookup_symbols(&self, reading: &str) -> Vec<SymbView<'_>> {
        let mut out = Vec::new();
        if !self.valid || self.sec.symb_count == 0 || reading.is_empty() {
            return out;
        }
        let data = self.bytes();
        let pool_len = self.sec.symb_pool_bytes as usize;
        let pool = &data[self.sec.symb_pool_off..self.sec.symb_pool_off + pool_len];
        let n = self.sec.symb_count as usize;
        let target = reading.as_bytes();

        let key_at = |idx: usize| -> &[u8] {
            let off = self.sec.symb_entries_off + idx * SYMB_ENTRY_SIZE;
            let ro = read_u32(data, off) as usize;
            let rl = read_u16(data, off + 12) as usize;
            if ro.saturating_add(rl) > pool_len {
                return &[];
            }
            &pool[ro..ro + rl]
        };

        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if key_at(mid) < target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        for i in lo..n {
            if key_at(i) != target {
                break;
            }
            let off = self.sec.symb_entries_off + i * SYMB_ENTRY_SIZE;
            let vo = read_u32(data, off + 4) as usize;
            let d_off = read_u32(data, off + 8) as usize;
            let vl = read_u16(data, off + 14) as usize;
            let d_len = read_u16(data, off + 16) as usize;
            let kind = data[off + 18];
            let cursor_offset = data[off + 19] as i8;
            if vo.saturating_add(vl) > pool_len || d_off.saturating_add(d_len) > pool_len {
                continue;
            }
            if let (Ok(val), Ok(desc)) = (
                std::str::from_utf8(&pool[vo..vo + vl]),
                std::str::from_utf8(&pool[d_off..d_off + d_len]),
            ) {
                out.push(SymbView {
                    value: val,
                    desc,
                    kind,
                    cursor_offset,
                });
            }
        }
        out
    }

    // --- USRP ---

    pub fn lookup_user_pos(&self, pos_type: u16) -> UserPosInfo {
        if self.valid && self.sec.usrp_count > 0 {
            let data = self.bytes();
            let n = self.sec.usrp_count as usize;
            let mut lo = 0usize;
            let mut hi = n;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let pt = read_u16(data, self.sec.usrp_entries_off + mid * USRP_ENTRY_SIZE);
                if pt < pos_type {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo < n {
                let off = self.sec.usrp_entries_off + lo * USRP_ENTRY_SIZE;
                if read_u16(data, off) == pos_type {
                    return UserPosInfo {
                        lid: read_u16(data, off + 2),
                        rid: read_u16(data, off + 4),
                        cost: read_i16(data, off + 6),
                    };
                }
            }
        }
        UserPosInfo::default()
    }
}
