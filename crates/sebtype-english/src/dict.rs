//! Memory-mapped English binary lexicon (`en_US.dict`) and in-memory user trie.
//! Apache-2.0, SebType.

use std::path::Path;

use crate::unicode::{utf8_decode, utf8_encode};
use sebtype_core::mmap::MappedFile;

pub const MAX_WORD_LENGTH: usize = 48;
pub const NO_OFFSET: u32 = u32::MAX;

const MAGIC: [u8; 4] = [0x9B, 0xC1, 0x3A, 0xFE];
const VERSION: u16 = 202;
const FLAG_MULTI: u8 = 0x20;
const FLAG_TERMINAL: u8 = 0x10;
const FLAG_SHORTCUT: u8 = 0x08;
const FLAG_BIGRAM: u8 = 0x04;
const FLAG_NOT_A_WORD: u8 = 0x02;
const FLAG_OFFENSIVE: u8 = 0x01;
const CHAR_END: u8 = 0x1F;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShortcutTarget {
    pub word: String,
    /// `0..=15`; `15` = whitelist (autocorrectable).
    pub freq: u8,
}

impl ShortcutTarget {
    #[inline]
    pub const fn is_whitelist(&self) -> bool {
        self.freq == 15
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WordInfo {
    pub found: bool,
    /// `0..=255`.
    pub freq: u8,
    pub not_a_word: bool,
    pub offensive: bool,
    pub shortcuts: Vec<ShortcutTarget>,
}

#[derive(Clone, Copy, Debug)]
pub struct NodeView {
    /// Unique handle for this node.
    pub node_offset: u32,
    /// Child array handle (`NO_OFFSET` if none).
    pub children_offset: u32,
    /// Shortcuts handle (`NO_OFFSET` if none).
    pub shortcuts_offset: u32,
    pub chars: [u32; MAX_WORD_LENGTH],
    pub char_count: u8,
    pub freq: u8,
    pub terminal: bool,
    pub not_a_word: bool,
    pub offensive: bool,
}

impl Default for NodeView {
    fn default() -> Self {
        Self {
            node_offset: NO_OFFSET,
            children_offset: NO_OFFSET,
            shortcuts_offset: NO_OFFSET,
            chars: [0; MAX_WORD_LENGTH],
            char_count: 0,
            freq: 0,
            terminal: false,
            not_a_word: false,
            offensive: false,
        }
    }
}

/// Shared traversal interface implemented by both `EnDict` and `MemoryTrie` so the spatial and T9
/// decoders run identically across all lexicons.
pub trait Lexicon {
    fn root_children_offset(&self) -> u32;
    fn read_node(&self, node_offset: u32, out: &mut NodeView) -> bool;
    fn read_shortcuts(&self, shortcuts_offset: u32, out: &mut Vec<ShortcutTarget>);
    /// Iterates all children in the radix node array at `array_offset`. Return `false` to stop early.
    fn for_each_child<F: FnMut(&NodeView) -> bool>(&self, array_offset: u32, f: F);
}

#[inline]
fn read_be16(p: &[u8]) -> u16 {
    ((p[0] as u16) << 8) | (p[1] as u16)
}

#[inline]
fn read_be24(p: &[u8]) -> u32 {
    ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | (p[2] as u32)
}

#[inline]
fn read_be32(p: &[u8]) -> u32 {
    ((p[0] as u32) << 24) | ((p[1] as u32) << 16) | ((p[2] as u32) << 8) | (p[3] as u32)
}

fn read_raw_char(buf: &[u8], pos: &mut usize, out: &mut u32, table: Option<&[u32]>) -> bool {
    if *pos >= buf.len() {
        return false;
    }
    let b = buf[*pos];
    if b < 0x20 {
        if *pos + 3 > buf.len() {
            return false;
        }
        *out = read_be24(&buf[*pos..*pos + 3]);
        *pos += 3;
        return true;
    }
    *pos += 1;
    if let Some(tbl) = table {
        let idx = (b - 0x20) as usize;
        if idx < tbl.len() {
            *out = tbl[idx];
            return true;
        }
    }
    *out = b as u32;
    true
}

fn read_raw_string(buf: &[u8], pos: &mut usize, out: &mut Vec<u32>, table: Option<&[u32]>) -> bool {
    out.clear();
    while *pos < buf.len() {
        if buf[*pos] == CHAR_END {
            *pos += 1;
            return true;
        }
        let mut cp = 0u32;
        if !read_raw_char(buf, pos, &mut cp, table) {
            return false;
        }
        out.push(cp);
    }
    false
}

/// Zero-copy mmapped reader for SebType's `en_US.dict` (format 202 radix trie).
#[derive(Default)]
pub struct EnDict {
    mapping: Option<MappedFile>,
    body_offset: usize,
    code_point_table: Vec<u32>,
    valid: bool,
}

impl EnDict {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn close(&mut self) {
        self.valid = false;
        self.mapping = None;
        self.body_offset = 0;
        self.code_point_table.clear();
    }

    pub fn open_buffer(&mut self, bytes: Vec<u8>) -> bool {
        self.close();
        if bytes.is_empty() {
            return false;
        }
        self.open_mapping(MappedFile::from_vec(bytes))
    }

    pub fn open_file(&mut self, path: impl AsRef<Path>, offset: i64, length: i64) -> bool {
        self.close();
        let path = path.as_ref();
        if path.as_os_str().is_empty() || offset < 0 || length < 0 {
            return false;
        }
        // SAFETY: `en_US.dict` and read-only APK/container assets are immutable while mapped.
        let Some(mapping) = (unsafe { MappedFile::open_region(path, offset, length) }) else {
            return false;
        };
        self.open_mapping(mapping)
    }

    fn open_mapping(&mut self, mapping: MappedFile) -> bool {
        let base = mapping.as_slice();
        if base.len() < 12 {
            return false;
        }
        if base[..4] != MAGIC {
            return false;
        }
        if read_be16(&base[4..6]) != VERSION {
            return false;
        }
        let header_size = read_be32(&base[8..12]) as usize;
        if header_size < 12 || header_size > base.len() {
            return false;
        }

        // Parse header key/value attributes to extract optional codePointTable.
        let header = &base[..header_size];
        let mut pos = 12usize;
        let mut key = Vec::new();
        let mut val = Vec::new();
        let mut code_point_table = Vec::new();
        const CODE_POINT_TABLE_KEY: &[u32] = &[
            b'c' as u32,
            b'o' as u32,
            b'd' as u32,
            b'e' as u32,
            b'P' as u32,
            b'o' as u32,
            b'i' as u32,
            b'n' as u32,
            b't' as u32,
            b'T' as u32,
            b'a' as u32,
            b'b' as u32,
            b'l' as u32,
            b'e' as u32,
        ];
        while pos < header_size {
            if !read_raw_string(header, &mut pos, &mut key, None) {
                return false;
            }
            if !read_raw_string(header, &mut pos, &mut val, None) {
                return false;
            }
            if key == CODE_POINT_TABLE_KEY {
                code_point_table.clear();
                code_point_table.extend_from_slice(&val);
            }
        }

        self.mapping = Some(mapping);
        self.body_offset = header_size;
        self.code_point_table = code_point_table;
        self.valid = true;
        true
    }

    #[inline]
    pub fn valid(&self) -> bool {
        self.valid
    }

    #[inline]
    fn body(&self) -> &[u8] {
        match &self.mapping {
            Some(m) => &m.as_slice()[self.body_offset..],
            None => &[],
        }
    }

    fn read_char(&self, pos: &mut usize, out: &mut u32, use_table: bool) -> bool {
        let tbl = if use_table && !self.code_point_table.is_empty() {
            Some(self.code_point_table.as_slice())
        } else {
            None
        };
        read_raw_char(self.body(), pos, out, tbl)
    }

    fn read_string(
        &self,
        pos: &mut usize,
        out: &mut [u32; MAX_WORD_LENGTH],
        out_len: &mut u8,
        use_table: bool,
    ) -> bool {
        *out_len = 0;
        let body = self.body();
        let tbl = if use_table && !self.code_point_table.is_empty() {
            Some(self.code_point_table.as_slice())
        } else {
            None
        };
        while *pos < body.len() {
            if body[*pos] == CHAR_END {
                *pos += 1;
                return true;
            }
            let mut cp = 0u32;
            if !read_raw_char(body, pos, &mut cp, tbl) {
                return false;
            }
            if (*out_len as usize) < MAX_WORD_LENGTH {
                out[*out_len as usize] = cp;
                *out_len += 1;
            }
        }
        false
    }

    fn parse_node_at(&self, mut pos: usize, out: &mut NodeView, next_pos: &mut usize) -> bool {
        let body = self.body();
        if pos >= body.len() {
            return false;
        }
        out.node_offset = pos as u32;
        let flags = body[pos];
        pos += 1;
        out.terminal = (flags & FLAG_TERMINAL) != 0;
        out.not_a_word = (flags & FLAG_NOT_A_WORD) != 0;
        out.offensive = (flags & FLAG_OFFENSIVE) != 0;
        out.freq = 0;
        out.children_offset = NO_OFFSET;
        out.shortcuts_offset = NO_OFFSET;

        if (flags & FLAG_MULTI) != 0 {
            if !self.read_string(&mut pos, &mut out.chars, &mut out.char_count, true) {
                return false;
            }
        } else {
            let mut cp = 0u32;
            if !self.read_char(&mut pos, &mut cp, true) {
                return false;
            }
            out.chars[0] = cp;
            out.char_count = 1;
        }

        if out.terminal {
            if pos >= body.len() {
                return false;
            }
            out.freq = body[pos];
            pos += 1;
        }

        let child_size = (flags >> 6) as usize;
        if child_size > 0 {
            if pos + child_size > body.len() {
                return false;
            }
            let mut rel = 0usize;
            for k in 0..child_size {
                rel = (rel << 8) | (body[pos + k] as usize);
            }
            let target = pos.checked_add(rel);
            pos += child_size;
            if let Some(target) = target {
                if target < body.len() {
                    out.children_offset = target as u32;
                }
            }
        }

        if (flags & FLAG_SHORTCUT) != 0 {
            if pos + 2 > body.len() {
                return false;
            }
            let sc_size = read_be16(&body[pos..pos + 2]) as usize;
            if sc_size < 2 || pos + sc_size > body.len() {
                return false;
            }
            out.shortcuts_offset = pos as u32;
            pos += sc_size;
        }

        // Skip any bigram list if present (en_US.dict has none, but handle defensively).
        if (flags & FLAG_BIGRAM) != 0 {
            while pos < body.len() {
                let bf = body[pos];
                pos += 1;
                let addr_size = ((bf >> 4) & 0x03) as usize;
                if pos + addr_size > body.len() {
                    return false;
                }
                pos += addr_size;
                if (bf & 0x80) == 0 {
                    break;
                }
            }
        }

        *next_pos = pos;
        true
    }

    pub fn lookup(&self, cps: &[u32]) -> WordInfo {
        let mut info = WordInfo::default();
        if !self.valid || cps.is_empty() || self.body().is_empty() {
            return info;
        }

        let mut array_offset = 0u32;
        let mut idx = 0usize;
        while array_offset != NO_OFFSET && idx < cps.len() {
            let mut matched = false;
            self.for_each_child(array_offset, |node| {
                if node.char_count == 0 {
                    return true;
                }
                if node.chars[0] > cps[idx] {
                    return false; // sorted by first code point
                }
                if node.chars[0] != cps[idx] {
                    return true;
                }
                let cc = node.char_count as usize;
                if idx + cc > cps.len() {
                    return false;
                }
                for k in 1..cc {
                    if node.chars[k] != cps[idx + k] {
                        return false;
                    }
                }
                idx += cc;
                matched = true;
                if idx == cps.len() {
                    if node.terminal {
                        info.found = true;
                        info.freq = node.freq;
                        info.not_a_word = node.not_a_word;
                        info.offensive = node.offensive;
                        if node.shortcuts_offset != NO_OFFSET {
                            self.read_shortcuts(node.shortcuts_offset, &mut info.shortcuts);
                        }
                    }
                    array_offset = NO_OFFSET;
                } else {
                    array_offset = node.children_offset;
                }
                false
            });
            if !matched {
                break;
            }
        }
        info
    }

    pub fn has(&self, utf8: &str) -> bool {
        if !self.valid || utf8.is_empty() {
            return false;
        }
        let cps = utf8_decode(utf8);
        let info = self.lookup(&cps);
        info.found && !info.not_a_word
    }

    pub fn offensive(&self, utf8: &str) -> bool {
        if !self.valid || utf8.is_empty() {
            return false;
        }
        let cps = utf8_decode(utf8);
        let info = self.lookup(&cps);
        info.found && !info.not_a_word && info.offensive
    }
}

impl Lexicon for EnDict {
    #[inline]
    fn root_children_offset(&self) -> u32 {
        if self.valid && !self.body().is_empty() {
            0
        } else {
            NO_OFFSET
        }
    }

    fn read_node(&self, node_offset: u32, out: &mut NodeView) -> bool {
        let body = self.body();
        if !self.valid || node_offset == NO_OFFSET || (node_offset as usize) >= body.len() {
            return false;
        }
        let mut next_pos = 0usize;
        self.parse_node_at(node_offset as usize, out, &mut next_pos)
    }

    fn read_shortcuts(&self, shortcuts_offset: u32, out: &mut Vec<ShortcutTarget>) {
        let body = self.body();
        let off = shortcuts_offset as usize;
        if !self.valid || shortcuts_offset == NO_OFFSET || off + 2 > body.len() {
            return;
        }
        let sc_size = read_be16(&body[off..off + 2]) as usize;
        let end = off + sc_size;
        if sc_size < 2 || end > body.len() {
            return;
        }
        let mut pos = off + 2;
        let mut target = Vec::new();
        while pos < end {
            let sflags = body[pos];
            pos += 1;
            if !read_raw_string(&body[..end], &mut pos, &mut target, None) {
                break;
            }
            out.push(ShortcutTarget {
                word: utf8_encode(&target),
                freq: sflags & 0x0F,
            });
        }
    }

    fn for_each_child<F: FnMut(&NodeView) -> bool>(&self, array_offset: u32, mut f: F) {
        let body = self.body();
        if !self.valid || array_offset == NO_OFFSET || (array_offset as usize) >= body.len() {
            return;
        }
        let mut pos = array_offset as usize;
        let mut count = body[pos] as u32;
        pos += 1;
        if (count & 0x80) != 0 {
            if pos >= body.len() {
                return;
            }
            count = ((count & 0x7F) << 8) | (body[pos] as u32);
            pos += 1;
        }
        let mut node = NodeView::default();
        for _ in 0..count {
            let mut next_pos = pos;
            if !self.parse_node_at(pos, &mut node, &mut next_pos) {
                return;
            }
            pos = next_pos;
            if !f(&node) {
                return;
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
struct MemNode {
    cp: u32,
    freq: u8,
    terminal: bool,
    not_a_word: bool,
    children: Vec<u32>,
    shortcuts: Vec<ShortcutTarget>,
}

/// Lightweight in-memory trie (used by `EnHistoryStore` and `EnPersonalStore`) exposing the same
/// traversal interface as `EnDict` so the spatial and T9 decoders run identically across all lexicons.
#[derive(Clone, Debug)]
pub struct MemoryTrie {
    nodes: Vec<MemNode>,
}

impl Default for MemoryTrie {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryTrie {
    pub fn new() -> Self {
        let mut trie = Self { nodes: Vec::new() };
        trie.clear();
        trie
    }

    pub fn clear(&mut self) {
        self.nodes.clear();
        self.nodes.push(MemNode::default()); // node 0 = virtual root
    }

    #[inline]
    pub fn empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    fn fill_view(&self, idx: u32, out: &mut NodeView) {
        let n = &self.nodes[idx as usize];
        out.node_offset = idx;
        out.children_offset = if n.children.is_empty() {
            NO_OFFSET
        } else {
            idx
        };
        out.shortcuts_offset = if n.shortcuts.is_empty() {
            NO_OFFSET
        } else {
            idx
        };
        out.chars[0] = n.cp;
        out.char_count = 1;
        out.freq = n.freq;
        out.terminal = n.terminal;
        out.not_a_word = n.not_a_word;
        out.offensive = false;
    }

    /// Inserts or updates a word entry (replaces shortcuts when `replace_shortcuts` is true, otherwise appends).
    pub fn put(
        &mut self,
        cps: &[u32],
        freq: u8,
        not_a_word: bool,
        shortcuts: Vec<ShortcutTarget>,
        replace_shortcuts: bool,
    ) {
        if cps.is_empty() || cps.len() >= MAX_WORD_LENGTH {
            return;
        }
        let mut cur = 0usize;
        for &cp in cps {
            let mut next = NO_OFFSET;
            for &ch in &self.nodes[cur].children {
                if self.nodes[ch as usize].cp == cp {
                    next = ch;
                    break;
                }
            }
            if next == NO_OFFSET {
                next = self.nodes.len() as u32;
                self.nodes.push(MemNode {
                    cp,
                    ..MemNode::default()
                });
                let pos = self.nodes[cur]
                    .children
                    .partition_point(|&a| self.nodes[a as usize].cp < cp);
                self.nodes[cur].children.insert(pos, next);
            }
            cur = next as usize;
        }
        let n = &mut self.nodes[cur];
        n.terminal = true;
        n.freq = freq;
        n.not_a_word = not_a_word;
        if replace_shortcuts {
            n.shortcuts = shortcuts;
        } else {
            n.shortcuts.extend(shortcuts);
        }
    }

    pub fn remove_word(&mut self, cps: &[u32]) -> bool {
        if cps.is_empty() {
            return false;
        }
        let mut cur = 0usize;
        for &cp in cps {
            let mut next = NO_OFFSET;
            for &ch in &self.nodes[cur].children {
                if self.nodes[ch as usize].cp == cp {
                    next = ch;
                    break;
                }
            }
            if next == NO_OFFSET {
                return false;
            }
            cur = next as usize;
        }
        let n = &mut self.nodes[cur];
        if !n.terminal {
            return false;
        }
        n.terminal = false;
        n.freq = 0;
        n.not_a_word = false;
        n.shortcuts.clear();
        true
    }

    pub fn lookup(&self, cps: &[u32]) -> WordInfo {
        let mut info = WordInfo::default();
        if cps.is_empty() {
            return info;
        }
        let mut cur = 0usize;
        for &cp in cps {
            let mut next = NO_OFFSET;
            for &ch in &self.nodes[cur].children {
                if self.nodes[ch as usize].cp == cp {
                    next = ch;
                    break;
                }
            }
            if next == NO_OFFSET {
                return info;
            }
            cur = next as usize;
        }
        let n = &self.nodes[cur];
        if n.terminal {
            info.found = true;
            info.freq = n.freq;
            info.not_a_word = n.not_a_word;
            info.shortcuts = n.shortcuts.clone();
        }
        info
    }

    pub fn has(&self, utf8: &str) -> bool {
        if utf8.is_empty() {
            return false;
        }
        let cps = utf8_decode(utf8);
        let info = self.lookup(&cps);
        info.found && !info.not_a_word
    }
}

impl Lexicon for MemoryTrie {
    #[inline]
    fn root_children_offset(&self) -> u32 {
        if self.nodes.len() > 1 {
            0
        } else {
            NO_OFFSET
        }
    }

    fn read_node(&self, node_offset: u32, out: &mut NodeView) -> bool {
        if node_offset == 0 || (node_offset as usize) >= self.nodes.len() {
            return false;
        }
        self.fill_view(node_offset, out);
        true
    }

    fn read_shortcuts(&self, shortcuts_offset: u32, out: &mut Vec<ShortcutTarget>) {
        if shortcuts_offset == 0 || (shortcuts_offset as usize) >= self.nodes.len() {
            return;
        }
        out.extend(
            self.nodes[shortcuts_offset as usize]
                .shortcuts
                .iter()
                .cloned(),
        );
    }

    fn for_each_child<F: FnMut(&NodeView) -> bool>(&self, parent_idx: u32, mut f: F) {
        if parent_idx == NO_OFFSET || (parent_idx as usize) >= self.nodes.len() {
            return;
        }
        let mut view = NodeView::default();
        for &child_idx in &self.nodes[parent_idx as usize].children {
            self.fill_view(child_idx, &mut view);
            if !f(&view) {
                return;
            }
        }
    }
}
