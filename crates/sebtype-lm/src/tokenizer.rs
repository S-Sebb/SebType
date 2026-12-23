//! Character-level and SentencePiece BPE tokenizer with open-addressed FNV-1a power-of-2 flat hash table.
//! Apache-2.0, SebType.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use crate::format::{
    PieceType, SblmHeader, SblmVocabEntry, FLAG_ADD_DUMMY_PREFIX, FLAG_TOKENIZER_BPE,
    SBLM_VOCAB_ENTRY_SIZE,
};

const SP_SPACE: &[u8] = "\u{2581}".as_bytes(); // U+2581 "▁"

#[inline]
fn hash_piece(s: &[u8]) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for &c in s {
        h ^= c as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

#[inline]
fn utf8_char_len(c: u8) -> usize {
    if c < 0x80 {
        1
    } else if (c >> 5) == 0x6 {
        2
    } else if (c >> 4) == 0xE {
        3
    } else if (c >> 3) == 0x1E {
        4
    } else {
        1
    }
}

fn parse_byte_piece(raw: &[u8]) -> Option<u8> {
    if raw.len() != 6 || raw[0] != b'<' || raw[1] != b'0' || raw[2] != b'x' || raw[5] != b'>' {
        return None;
    }
    let hex_val = |ch: u8| -> Option<u8> {
        match ch {
            b'0'..=b'9' => Some(ch - b'0'),
            b'A'..=b'F' => Some(ch - b'A' + 10),
            b'a'..=b'f' => Some(ch - b'a' + 10),
            _ => None,
        }
    };
    let hi = hex_val(raw[3])?;
    let lo = hex_val(raw[4])?;
    Some((hi << 4) | lo)
}

fn append_replace_sp_space(raw: &[u8], out: &mut Vec<u8>) {
    let mut i = 0;
    while i < raw.len() {
        if i + 3 <= raw.len() && &raw[i..i + 3] == SP_SPACE {
            out.push(b' ');
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
}

pub struct Tokenizer {
    vocab_size: usize,
    is_bpe: bool,
    add_dummy_prefix: bool,
    bos_id: i32,
    eos_id: i32,
    unk_id: i32,
    tok_t_id: i32,
    tok_s_id: i32,
    tok_e_id: i32,
    tok_b_id: i32,

    // Contiguous pools + (offset, len) spans eliminate ~32k per-piece heap allocations.
    raw_pool: Vec<u8>,
    raw_spans: Vec<(u32, u16)>,
    text_pool: Vec<u8>,
    text_spans: Vec<(u32, u32)>,
    types: Vec<PieceType>,
    scores: Vec<f32>,

    // Open-addressed power-of-2 flat hash table (piece raw bytes -> vocab id; -1 = empty).
    hash_table: Vec<i32>,
    hash_mask: u32,
    byte_token: [i32; 256],
}

impl Default for Tokenizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Tokenizer {
    pub fn new() -> Self {
        Self {
            vocab_size: 0,
            is_bpe: false,
            add_dummy_prefix: false,
            bos_id: -1,
            eos_id: -1,
            unk_id: 0,
            tok_t_id: -1,
            tok_s_id: -1,
            tok_e_id: -1,
            tok_b_id: -1,
            raw_pool: Vec::new(),
            raw_spans: Vec::new(),
            text_pool: Vec::new(),
            text_spans: Vec::new(),
            types: Vec::new(),
            scores: Vec::new(),
            hash_table: Vec::new(),
            hash_mask: 0,
            byte_token: [-1; 256],
        }
    }

    pub fn clear(&mut self) {
        self.vocab_size = 0;
        self.is_bpe = false;
        self.add_dummy_prefix = false;
        self.bos_id = -1;
        self.eos_id = -1;
        self.unk_id = 0;
        self.tok_t_id = -1;
        self.tok_s_id = -1;
        self.tok_e_id = -1;
        self.tok_b_id = -1;
        self.raw_pool.clear();
        self.raw_pool.shrink_to_fit();
        self.raw_spans.clear();
        self.raw_spans.shrink_to_fit();
        self.text_pool.clear();
        self.text_pool.shrink_to_fit();
        self.text_spans.clear();
        self.text_spans.shrink_to_fit();
        self.types.clear();
        self.types.shrink_to_fit();
        self.scores.clear();
        self.scores.shrink_to_fit();
        self.hash_table.clear();
        self.hash_table.shrink_to_fit();
        self.hash_mask = 0;
        self.byte_token = [-1; 256];
    }

    pub fn init(&mut self, hdr: &SblmHeader, vocab_data: &[u8]) -> bool {
        self.clear();
        let vocab_size = hdr.vocab_size as usize;
        self.vocab_size = vocab_size;
        self.is_bpe = (hdr.flags & FLAG_TOKENIZER_BPE) != 0;
        self.add_dummy_prefix = (hdr.flags & FLAG_ADD_DUMMY_PREFIX) != 0;
        self.bos_id = hdr.bos_id;
        self.eos_id = hdr.eos_id;
        self.unk_id = hdr.unk_id;
        self.tok_t_id = hdr.tok_t_id;
        self.tok_s_id = hdr.tok_s_id;
        self.tok_e_id = hdr.tok_e_id;
        self.tok_b_id = hdr.tok_b_id;

        if vocab_size == 0 {
            return false;
        }
        let table_bytes = match vocab_size.checked_mul(SBLM_VOCAB_ENTRY_SIZE) {
            Some(b) if b <= vocab_data.len() => b,
            _ => {
                self.clear();
                return false;
            }
        };
        let str_pool = &vocab_data[table_bytes..];

        self.raw_pool = str_pool.to_vec();
        self.raw_spans.reserve_exact(vocab_size);
        self.text_pool.reserve(str_pool.len());
        self.text_spans.reserve_exact(vocab_size);
        self.types.reserve_exact(vocab_size);
        self.scores.reserve_exact(vocab_size);

        // Next power of 2 >= 2 * vocab_size (~50% max load factor).
        let mut table_cap = 16usize;
        while table_cap < vocab_size * 2 {
            table_cap <<= 1;
        }
        self.hash_table = vec![-1i32; table_cap];
        self.hash_mask = (table_cap - 1) as u32;

        for id in 0..vocab_size {
            let off = id * SBLM_VOCAB_ENTRY_SIZE;
            let e = match SblmVocabEntry::parse(&vocab_data[off..off + SBLM_VOCAB_ENTRY_SIZE]) {
                Some(v) => v,
                None => {
                    self.clear();
                    return false;
                }
            };
            let s_off = e.str_offset as usize;
            let s_len = e.str_len as usize;
            if s_off
                .checked_add(s_len)
                .is_none_or(|end| end > str_pool.len())
            {
                self.clear();
                return false;
            }
            let raw = &self.raw_pool[s_off..s_off + s_len];
            let ptype = PieceType::from_u8(e.piece_type);
            self.raw_spans.push((e.str_offset, e.str_len));
            self.types.push(ptype);
            self.scores.push(e.score);

            let mut slot = (hash_piece(raw) as u32) & self.hash_mask;
            while self.hash_table[slot as usize] >= 0 {
                let existing = self.hash_table[slot as usize] as usize;
                let (eo, el) = self.raw_spans[existing];
                if &self.raw_pool[eo as usize..eo as usize + el as usize] == raw {
                    break;
                }
                slot = (slot + 1) & self.hash_mask;
            }
            if self.hash_table[slot as usize] < 0 {
                self.hash_table[slot as usize] = id as i32;
            }

            let text_start = self.text_pool.len() as u32;
            if ptype == PieceType::Byte {
                if let Some(byte_val) = parse_byte_piece(raw) {
                    self.byte_token[byte_val as usize] = id as i32;
                    self.text_pool.push(byte_val);
                } else {
                    append_replace_sp_space(raw, &mut self.text_pool);
                }
            } else if matches!(
                ptype,
                PieceType::Control | PieceType::Unknown | PieceType::Unused
            ) {
                // empty text
            } else {
                append_replace_sp_space(raw, &mut self.text_pool);
                if let Some(byte_val) = parse_byte_piece(raw) {
                    if self.byte_token[byte_val as usize] < 0 {
                        self.byte_token[byte_val as usize] = id as i32;
                    }
                }
            }
            let text_len = (self.text_pool.len() as u32) - text_start;
            self.text_spans.push((text_start, text_len));
        }
        true
    }

    #[inline]
    pub fn vocab_size(&self) -> usize {
        self.vocab_size
    }
    #[inline]
    pub fn is_bpe(&self) -> bool {
        self.is_bpe
    }
    #[inline]
    pub fn add_dummy_prefix(&self) -> bool {
        self.add_dummy_prefix
    }
    #[inline]
    pub fn bos_id(&self) -> i32 {
        self.bos_id
    }
    #[inline]
    pub fn eos_id(&self) -> i32 {
        self.eos_id
    }
    #[inline]
    pub fn unk_id(&self) -> i32 {
        self.unk_id
    }
    #[inline]
    pub fn tok_t_id(&self) -> i32 {
        self.tok_t_id
    }
    #[inline]
    pub fn tok_s_id(&self) -> i32 {
        self.tok_s_id
    }
    #[inline]
    pub fn tok_e_id(&self) -> i32 {
        self.tok_e_id
    }
    #[inline]
    pub fn tok_b_id(&self) -> i32 {
        self.tok_b_id
    }

    #[inline]
    pub fn piece_raw_bytes(&self, id: usize) -> &[u8] {
        let (off, len) = self.raw_spans[id];
        &self.raw_pool[off as usize..off as usize + len as usize]
    }

    #[inline]
    pub fn piece_raw(&self, id: usize) -> &str {
        std::str::from_utf8(self.piece_raw_bytes(id)).unwrap_or("")
    }

    #[inline]
    pub fn piece_text_bytes(&self, id: usize) -> &[u8] {
        let (off, len) = self.text_spans[id];
        &self.text_pool[off as usize..off as usize + len as usize]
    }

    #[inline]
    pub fn piece_text(&self, id: usize) -> &str {
        std::str::from_utf8(self.piece_text_bytes(id)).unwrap_or("")
    }

    #[inline]
    pub fn piece_type(&self, id: usize) -> PieceType {
        self.types[id]
    }

    #[inline]
    pub fn piece_score(&self, id: usize) -> f32 {
        self.scores[id]
    }

    #[inline]
    pub fn is_control(&self, id: usize) -> bool {
        matches!(
            self.types[id],
            PieceType::Control | PieceType::Unknown | PieceType::Unused
        )
    }

    #[inline]
    pub fn find_piece_bytes(&self, raw: &[u8]) -> i32 {
        if self.hash_table.is_empty() {
            return -1;
        }
        let mut slot = (hash_piece(raw) as u32) & self.hash_mask;
        loop {
            let id = self.hash_table[slot as usize];
            if id < 0 {
                return -1;
            }
            let (off, len) = self.raw_spans[id as usize];
            if &self.raw_pool[off as usize..off as usize + len as usize] == raw {
                return id;
            }
            slot = (slot + 1) & self.hash_mask;
        }
    }

    #[inline]
    pub fn find_piece(&self, raw: &str) -> i32 {
        self.find_piece_bytes(raw.as_bytes())
    }

    pub fn encode(&self, text: &str, add_bos: bool) -> Vec<i32> {
        if self.is_bpe {
            self.encode_bpe(text, add_bos)
        } else {
            self.encode_char(text, add_bos)
        }
    }

    pub fn encode_char(&self, text: &str, add_bos: bool) -> Vec<i32> {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len() + usize::from(add_bos));
        if add_bos && self.bos_id >= 0 {
            out.push(self.bos_id);
        }
        let mut i = 0;
        while i < bytes.len() {
            let n = utf8_char_len(bytes[i]).min(bytes.len() - i);
            let ch = &bytes[i..i + n];
            i += n;
            let lookup = if ch == b" " { SP_SPACE } else { ch };
            let found = self.find_piece_bytes(lookup);
            if found >= 0 {
                out.push(found);
                continue;
            }
            for &b in ch {
                let bt = self.byte_token[b as usize];
                out.push(if bt >= 0 { bt } else { self.unk_id });
            }
        }
        out
    }

    pub fn encode_bpe(&self, text: &str, add_bos: bool) -> Vec<i32> {
        let mut out = Vec::new();
        if add_bos && self.bos_id >= 0 {
            out.push(self.bos_id);
        }
        if text.is_empty() {
            return out;
        }

        let bytes = text.as_bytes();
        let mut norm = Vec::with_capacity(bytes.len() + 16);
        if self.add_dummy_prefix {
            norm.extend_from_slice(SP_SPACE);
        }
        for &b in bytes {
            if b == b' ' {
                norm.extend_from_slice(SP_SPACE);
            } else {
                norm.push(b);
            }
        }

        struct Symbol {
            start: usize,
            len: usize,
            prev: i32,
            next: i32,
        }
        let mut syms: Vec<Symbol> = Vec::with_capacity(norm.len());
        let mut i = 0;
        while i < norm.len() {
            let n = utf8_char_len(norm[i]).min(norm.len() - i);
            let idx = syms.len() as i32;
            syms.push(Symbol {
                start: i,
                len: n,
                prev: idx - 1,
                next: -1,
            });
            if idx > 0 {
                syms[(idx - 1) as usize].next = idx;
            }
            i += n;
        }

        #[derive(Clone, Copy)]
        struct Merge {
            score: f32,
            left: i32,
            right: i32,
            merged_len: usize,
        }
        impl PartialEq for Merge {
            fn eq(&self, other: &Self) -> bool {
                self.score == other.score && self.left == other.left
            }
        }
        impl Eq for Merge {}
        impl PartialOrd for Merge {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for Merge {
            fn cmp(&self, other: &Self) -> Ordering {
                // Max-heap by score; tie-break by leftmost position (smaller left wins).
                if self.score != other.score {
                    self.score.total_cmp(&other.score)
                } else {
                    other.left.cmp(&self.left)
                }
            }
        }

        let mut pq = BinaryHeap::new();
        let try_push = |pq: &mut BinaryHeap<Merge>, syms: &[Symbol], left: i32, right: i32| {
            if left < 0 || right < 0 {
                return;
            }
            let sl = &syms[left as usize];
            let sr = &syms[right as usize];
            if sl.len == 0 || sr.len == 0 {
                return;
            }
            let mlen = sl.len + sr.len;
            let id = self.find_piece_bytes(&norm[sl.start..sl.start + mlen]);
            if id < 0 {
                return;
            }
            let pt = self.types[id as usize];
            if pt != PieceType::Normal && pt != PieceType::UserDefined {
                return;
            }
            pq.push(Merge {
                score: self.scores[id as usize],
                left,
                right,
                merged_len: mlen,
            });
        };

        for idx in 0..syms.len().saturating_sub(1) {
            try_push(&mut pq, &syms, idx as i32, (idx + 1) as i32);
        }

        while let Some(top) = pq.pop() {
            let l = top.left as usize;
            let r = top.right as usize;
            if syms[l].len == 0
                || syms[r].len == 0
                || syms[l].next != top.right
                || syms[l].len + syms[r].len != top.merged_len
            {
                continue;
            }
            let sr_len = syms[r].len;
            let sr_next = syms[r].next;
            syms[l].len += sr_len;
            syms[r].len = 0;
            syms[l].next = sr_next;
            if sr_next >= 0 {
                syms[sr_next as usize].prev = top.left;
            }
            let sl_prev = syms[l].prev;
            try_push(&mut pq, &syms, sl_prev, top.left);
            try_push(&mut pq, &syms, top.left, sr_next);
        }

        out.reserve(syms.len());
        let mut idx = 0i32;
        while idx >= 0 {
            let s = &syms[idx as usize];
            if s.len > 0 {
                let piece = &norm[s.start..s.start + s.len];
                let id = self.find_piece_bytes(piece);
                if id >= 0 && self.types[id as usize] != PieceType::Unknown {
                    out.push(id);
                } else {
                    for &b in piece {
                        let bt = self.byte_token[b as usize];
                        out.push(if bt >= 0 { bt } else { self.unk_id });
                    }
                }
            }
            idx = s.next;
        }
        out
    }
}
