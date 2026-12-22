//! Shared CJK multi-line context normalization, anchored hysteresis windowing, and whole-character
//! token clamping for `zh_lm` and `ja_lm` (#815).
//! Exact port of `engines/sebtype-lm/cjk_context.h`. Apache-2.0, SebType.

#[inline]
pub fn next_codepoint_bytes(s: &[u8], pos: &mut usize) -> u32 {
    if *pos >= s.len() {
        return 0;
    }
    let c = s[*pos];
    if c < 0x80 {
        *pos += 1;
        return c as u32;
    }
    if (c >> 5) == 0x6 && *pos + 1 < s.len() {
        let c1 = s[*pos + 1];
        if (c1 & 0xc0) == 0x80 {
            *pos += 2;
            return (((c & 0x1f) as u32) << 6) | ((c1 & 0x3f) as u32);
        }
    }
    if (c >> 4) == 0xe && *pos + 2 < s.len() {
        let c1 = s[*pos + 1];
        let c2 = s[*pos + 2];
        if (c1 & 0xc0) == 0x80 && (c2 & 0xc0) == 0x80 {
            *pos += 3;
            return (((c & 0x0f) as u32) << 12)
                | (((c1 & 0x3f) as u32) << 6)
                | ((c2 & 0x3f) as u32);
        }
    }
    if (c >> 3) == 0x1e && *pos + 3 < s.len() {
        let c1 = s[*pos + 1];
        let c2 = s[*pos + 2];
        let c3 = s[*pos + 3];
        if (c1 & 0xc0) == 0x80 && (c2 & 0xc0) == 0x80 && (c3 & 0xc0) == 0x80 {
            *pos += 4;
            return (((c & 0x07) as u32) << 18)
                | (((c1 & 0x3f) as u32) << 12)
                | (((c2 & 0x3f) as u32) << 6)
                | ((c3 & 0x3f) as u32);
        }
    }
    *pos += 1;
    0
}

#[inline]
pub fn next_codepoint(s: &str, pos: &mut usize) -> u32 {
    next_codepoint_bytes(s.as_bytes(), pos)
}

#[inline]
pub fn is_turn_punct(cp: u32) -> bool {
    matches!(
        cp,
        0x3002 // 。
        | 0xFF01 // ！
        | 0xFF1F // ？
        | 0x0021 // !
        | 0x003F // ?
        | 0x2026 // …
        | 0x002E // .
        | 0x003B // ;
        | 0xFF1B // ；
        | 0x003A // :
        | 0xFF1A // ：
        | 0x002C // ,
        | 0xFF0C // ，
        | 0x3001 // 、
    )
}

pub fn normalize_context(context: &str) -> String {
    let bytes = context.as_bytes();
    let mut start = 0usize;
    let mut end = bytes.len();
    while end > 0 && (bytes[end - 1] == b'\n' || bytes[end - 1] == b'\r') {
        end -= 1;
    }
    let had_trailing_newline = end < bytes.len();
    while start < end && (bytes[start] == b'\n' || bytes[start] == b'\r') {
        start += 1;
    }

    let mut out = Vec::with_capacity((end - start) + if had_trailing_newline { 3 } else { 0 });
    let mut last_non_ws: u32 = 0;
    let mut i = start;
    while i < end {
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            while i < end {
                while i < end && (bytes[i] == b'\n' || bytes[i] == b'\r') {
                    i += 1;
                }
                let mut ws = i;
                while ws < end && (bytes[ws] == b' ' || bytes[ws] == b'\t') {
                    ws += 1;
                }
                if ws < end && (bytes[ws] == b'\n' || bytes[ws] == b'\r') {
                    i = ws;
                    continue;
                }
                break;
            }
            if last_non_ws != 0 && !is_turn_punct(last_non_ws) {
                while matches!(out.last(), Some(b' ' | b'\t')) {
                    out.pop();
                }
                out.extend_from_slice("。".as_bytes());
                last_non_ws = 0x3002;
            }
            continue;
        }
        let cp_start = i;
        let cp = next_codepoint_bytes(bytes, &mut i);
        out.extend_from_slice(&bytes[cp_start..i]);
        if cp != b' ' as u32 && cp != b'\t' as u32 && cp != 0x3000 {
            last_non_ws = cp;
        }
    }
    if had_trailing_newline && last_non_ws != 0 && !is_turn_punct(last_non_ws) {
        while matches!(out.last(), Some(b' ' | b'\t')) {
            out.pop();
        }
        out.extend_from_slice("。".as_bytes());
    }
    // SAFETY: input was valid UTF-8 and we only sliced on codepoint/ASCII boundaries and appended "。".
    String::from_utf8(out).expect("valid UTF-8")
}

pub fn utf8_char_offsets(s: &str) -> Vec<usize> {
    let bytes = s.as_bytes();
    let mut offsets = Vec::with_capacity(bytes.len() + 1);
    for (i, &b) in bytes.iter().enumerate() {
        if (b & 0xc0) != 0x80 {
            offsets.push(i);
        }
    }
    offsets.push(bytes.len());
    offsets
}

/// Exact equivalent of C++ `haystack.rfind(needle, max_start)`: finds the largest byte index
/// `at <= max_start` where `haystack[at..at + needle.len()] == needle`.
pub(crate) fn rfind_at_most(haystack: &[u8], needle: &[u8], max_start: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let last_possible = haystack.len() - needle.len();
    let mut i = max_start.min(last_possible);
    loop {
        if &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

pub struct ContextWindow {
    pub min_chars: usize,
    pub max_chars: usize,
    pub last: String,
}

impl Default for ContextWindow {
    fn default() -> Self {
        Self {
            min_chars: 128,
            max_chars: 256,
            last: String::new(),
        }
    }
}

impl ContextWindow {
    pub fn set_budget(&mut self, min_c: usize, max_c: usize, max_tokens_cap: usize) {
        self.max_chars = max_c.min(max_tokens_cap);
        self.min_chars = if self.max_chars == 0 {
            0
        } else {
            min_c.clamp(1, self.max_chars)
        };
    }

    pub fn clear(&mut self) {
        self.last.clear();
    }

    pub fn window(&self, context: &str) -> String {
        if self.max_chars == 0 {
            return String::new();
        }
        let norm = normalize_context(context);
        if norm.is_empty() {
            return String::new();
        }

        let offsets = utf8_char_offsets(&norm);
        let n_chars = offsets.len() - 1;
        if n_chars <= self.max_chars {
            return norm;
        }

        let earliest_byte = offsets[n_chars - self.max_chars];
        let latest_byte = offsets[n_chars - self.min_chars];
        if self.min_chars < self.max_chars && !self.last.is_empty() {
            let norm_b = norm.as_bytes();
            let last_b = self.last.as_bytes();
            let mut search_end = latest_byte;
            while let Some(at) = rfind_at_most(norm_b, last_b, search_end) {
                if at < earliest_byte {
                    break;
                }
                if (norm_b[at] & 0xc0) != 0x80 {
                    return norm[at..].to_string();
                }
                if at == 0 {
                    break;
                }
                search_end = at - 1;
            }
        }
        norm[latest_byte..].to_string()
    }

    /// Computes `[bos_id, ...context_tokens]` clamped to `<= max_ctx_tokens` by trimming whole UTF-8
    /// characters from the front whenever byte-fallback expands a character into multiple tokens.
    pub fn tokenize_clamped<F>(
        &mut self,
        context: &str,
        bos_id: i32,
        max_ctx_tokens: usize,
        mut encode: F,
    ) -> Vec<i32>
    where
        F: FnMut(&str) -> Vec<i32>,
    {
        let mut win = self.window(context);
        let mut text = encode(&win);
        let max_text_toks = max_ctx_tokens.saturating_sub(1);
        if text.len() > max_text_toks {
            let offsets = utf8_char_offsets(&win);
            let n_chars = offsets.len() - 1;
            let mut lo = 0usize;
            let mut hi = n_chars;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if encode(&win[offsets[mid]..]).len() <= max_text_toks {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            win = win[offsets[lo]..].to_string();
            text = encode(&win);
        }
        self.last = win;
        let mut out = Vec::with_capacity(1 + text.len());
        out.push(bos_id);
        out.extend_from_slice(&text);
        out
    }
}
