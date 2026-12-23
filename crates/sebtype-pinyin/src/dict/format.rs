//! Binary `SBZH` v1 format constants, little-endian readers, and section validation for [`super::PinyinDict`].

use sebtype_core::opencc::{ConvTable, CONV_HEADER_SIZE};

pub(super) const HEADER_SIZE: usize = 24;
const SECTION_DESC_SIZE: usize = 16;
pub(super) const SYL_ENTRY_SIZE: usize = 12;
const CHAR_HEADER_SIZE: usize = 16;
const WORD_HEADER_SIZE: usize = 16;
pub(super) const WORD_META_SIZE: usize = 8;
const TRIE_HEADER_SIZE: usize = 16;
pub(super) const TRIE_NODE_SIZE: usize = 12;
const ABBR_HEADER_SIZE: usize = 16;
pub(super) const ABBR_ENTRY_SIZE: usize = 12;
const BIGR_HEADER_SIZE: usize = 16;
const EMOJ_HEADER_SIZE: usize = 16;
pub(super) const EMOJ_ENTRY_SIZE: usize = 12;
const LATN_HEADER_SIZE: usize = 16;
pub(super) const LATN_ENTRY_SIZE: usize = 16;

#[inline]
pub(super) fn span_fits(offset: usize, bytes: usize, total: usize) -> bool {
    offset <= total && bytes <= total - offset
}

#[inline]
pub(super) fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
pub(super) fn read_i16_le(buf: &[u8], off: usize) -> i16 {
    i16::from_le_bytes([buf[off], buf[off + 1]])
}

#[inline]
pub(super) fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[derive(Clone, Copy, Default)]
struct SectionDesc {
    offset: usize,
    size: usize,
    count: u32,
}

/// Validated byte offsets and element counts for every section in a mapped `zh.dict` image.
#[derive(Default)]
pub(super) struct DictLayout {
    pub valid: bool,

    // SYLB
    pub syl_off: usize,
    pub syl_count: u32,

    // CHAR
    pub char_cps_off: usize,
    pub char_read_offs_off: usize,
    pub char_read_syls_off: usize,
    pub char_count: u32,
    pub char_read_count: u32,

    // WORD
    pub words_off: usize,
    pub word_chars_off: usize,
    pub word_count: u32,
    pub word_total_chars: u32,

    // TRIE
    pub trie_nodes_off: usize,
    pub trie_edge_target_off: usize,
    pub trie_edge_syl_off: usize,
    pub trie_node_count: u32,
    pub trie_edge_count: u32,

    // POST
    pub postings_off: usize,
    pub posting_count: u32,

    // ABBR
    pub abbr_entries_off: usize,
    pub abbr_words_off: usize,
    pub abbr_count: u32,
    pub abbr_word_count: u32,

    // BIGR
    pub bigr_offsets_off: usize,
    pub bigr_entries_off: usize,
    pub bigr_word_count: u32,
    pub bigr_count: u32,

    // CONV
    pub conv: ConvTable,

    // EMOJ
    pub emoj_entries_off: usize,
    pub emoj_pool_off: usize,
    pub emoj_count: u32,
    pub emoj_pool_bytes: u32,

    // LATN
    pub latn_entries_off: usize,
    pub latn_pool_off: usize,
    pub latn_count: u32,
    pub latn_pool_bytes: u32,
}

fn parse_sylb(base: &[u8], sec: SectionDesc, layout: &mut DictLayout) -> Option<()> {
    if sec.count < 2
        || sec.count > 1024
        || (sec.count as usize).checked_mul(SYL_ENTRY_SIZE)? > sec.size
    {
        return None;
    }
    for i in 0..sec.count as usize {
        if base[sec.offset + i * SYL_ENTRY_SIZE + 8] > 7 {
            return None;
        }
    }
    layout.syl_off = sec.offset;
    layout.syl_count = sec.count;
    Some(())
}

fn parse_char(base: &[u8], sec: SectionDesc, layout: &mut DictLayout) -> Option<()> {
    if sec.size < CHAR_HEADER_SIZE {
        return None;
    }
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
    let last_read_off = read_u32_le(base, layout.char_read_offs_off + (char_count as usize) * 4);
    (last_read_off <= reading_count).then_some(())
}

fn parse_word(base: &[u8], sec: SectionDesc, layout: &mut DictLayout) -> Option<()> {
    if sec.size < WORD_HEADER_SIZE {
        return None;
    }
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
    Some(())
}

fn parse_trie(base: &[u8], sec: SectionDesc, layout: &mut DictLayout) -> Option<()> {
    if sec.size < TRIE_HEADER_SIZE {
        return None;
    }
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
    Some(())
}

fn parse_abbr(base: &[u8], sec: SectionDesc, layout: &mut DictLayout) -> Option<()> {
    if sec.size < ABBR_HEADER_SIZE {
        return Some(());
    }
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
    Some(())
}

fn parse_bigr(base: &[u8], sec: SectionDesc, layout: &mut DictLayout) -> Option<()> {
    if sec.size < BIGR_HEADER_SIZE {
        return Some(());
    }
    let word_count = read_u32_le(base, sec.offset);
    let bigram_count = read_u32_le(base, sec.offset + 4);
    if bigram_count == 0 || word_count == 0 {
        return Some(());
    }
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
    let last_bigr = read_u32_le(base, layout.bigr_offsets_off + (word_count as usize) * 4);
    (last_bigr <= bigram_count).then_some(())
}

fn parse_pooled_table(
    base: &[u8],
    sec: SectionDesc,
    header_size: usize,
    entry_size: usize,
) -> Option<(usize, usize, u32, u32)> {
    let entry_count = read_u32_le(base, sec.offset);
    let string_pool_bytes = read_u32_le(base, sec.offset + 4);
    let ent_bytes = (entry_count as usize).checked_mul(entry_size)?;
    if !span_fits(header_size, ent_bytes, sec.size) {
        return None;
    }
    let entries_off = sec.offset + header_size;
    let pool_rel = header_size + ent_bytes;
    if !span_fits(pool_rel, string_pool_bytes as usize, sec.size) {
        return None;
    }
    Some((
        entries_off,
        sec.offset + pool_rel,
        entry_count,
        string_pool_bytes,
    ))
}

pub(super) fn parse_mapped(base: &[u8]) -> Option<DictLayout> {
    let size = base.len();
    if size < HEADER_SIZE || &base[0..4] != b"SBZH" {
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
                if !s_off.is_multiple_of(8) || !span_fits(s_off, s_size, size) {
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

    // Required sections: SYLB, CHAR, WORD, TRIE, POST.
    parse_sylb(base, find_section(b"SYLB")?, &mut layout)?;
    parse_char(base, find_section(b"CHAR")?, &mut layout)?;
    parse_word(base, find_section(b"WORD")?, &mut layout)?;
    parse_trie(base, find_section(b"TRIE")?, &mut layout)?;

    let post_sec = find_section(b"POST")?;
    if (post_sec.count as usize).checked_mul(4)? > post_sec.size {
        return None;
    }
    layout.postings_off = post_sec.offset;
    layout.posting_count = post_sec.count;

    // Optional sections: ABBR, BIGR, CONV, EMOJ, LATN.
    if let Some(sec) = find_section(b"ABBR") {
        parse_abbr(base, sec, &mut layout)?;
    }
    if let Some(sec) = find_section(b"BIGR") {
        parse_bigr(base, sec, &mut layout)?;
    }
    if let Some(sec) = find_section(b"CONV") {
        if sec.size >= CONV_HEADER_SIZE {
            layout.conv = ConvTable::parse(base, sec.offset, sec.size)?;
        }
    }
    if let Some(sec) = find_section(b"EMOJ") {
        if sec.size >= EMOJ_HEADER_SIZE {
            let (eo, po, cnt, pb) =
                parse_pooled_table(base, sec, EMOJ_HEADER_SIZE, EMOJ_ENTRY_SIZE)?;
            layout.emoj_entries_off = eo;
            layout.emoj_pool_off = po;
            layout.emoj_count = cnt;
            layout.emoj_pool_bytes = pb;
        }
    }
    if let Some(sec) = find_section(b"LATN") {
        if sec.size >= LATN_HEADER_SIZE {
            let (lo, po, cnt, pb) =
                parse_pooled_table(base, sec, LATN_HEADER_SIZE, LATN_ENTRY_SIZE)?;
            layout.latn_entries_off = lo;
            layout.latn_pool_off = po;
            layout.latn_count = cnt;
            layout.latn_pool_bytes = pb;
        }
    }

    layout.valid = true;
    Some(layout)
}
