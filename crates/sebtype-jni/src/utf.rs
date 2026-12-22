// Stack-buffered UTF-8 <-> UTF-16 conversion helpers for Android JNI (#870).
// Java's modified UTF-8 cannot carry 4-byte emoji sequences, so strings cross JNI as UTF-16.
// Apache-2.0, SebType.

use sebtype_core::Segment;

/// Maximum byte length handled by the zero-allocation stack buffer (`utf16_len <= utf8_len`).
pub const STACK_UTF16_MAX: usize = 256;

/// UTF-16 code unit count of a UTF-8 string.
#[inline]
pub fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    s.chars().map(char::len_utf16).sum()
}

/// Encodes `s` into a stack buffer `[u16; STACK_UTF16_MAX]` when `s.len() <= STACK_UTF16_MAX`
/// (which guarantees `utf16_len(s) <= STACK_UTF16_MAX`), calling `f` with the UTF-16 slice.
/// Falls back to a single heap `Vec<u16>` only for longer strings.
#[inline]
pub fn with_utf16<R>(s: &str, f: impl FnOnce(&[u16]) -> R) -> R {
    if s.len() <= STACK_UTF16_MAX {
        let mut buf = [0u16; STACK_UTF16_MAX];
        let mut n = 0usize;
        if s.is_ascii() {
            for &b in s.as_bytes() {
                buf[n] = b as u16;
                n += 1;
            }
        } else {
            for unit in s.encode_utf16() {
                buf[n] = unit;
                n += 1;
            }
        }
        f(&buf[..n])
    } else {
        let mut v = Vec::with_capacity(s.len());
        v.extend(s.encode_utf16());
        f(&v)
    }
}

/// Decodes a UTF-16 slice (from JNI `GetStringChars`) into a valid Rust UTF-8 `String`.
/// Unpaired surrogates are replaced with U+FFFD.
pub fn utf16_to_string(units: &[u16]) -> String {
    if units.is_empty() {
        return String::new();
    }
    // Fast path: pure ASCII strings (paths, settings, Latin words).
    if units.iter().all(|&u| u < 0x80) {
        let mut bytes = Vec::with_capacity(units.len());
        for &u in units {
            bytes.push(u as u8);
        }
        // SAFETY: Every byte is < 0x80, so valid UTF-8.
        return unsafe { String::from_utf8_unchecked(bytes) };
    }
    let mut out = String::with_capacity(units.len());
    for r in char::decode_utf16(units.iter().copied()) {
        out.push(r.unwrap_or('\u{FFFD}'));
    }
    out
}

/// Zero-allocation exact equality check between a UTF-8 `&str` and a UTF-16 slice from JNI.
#[inline]
pub fn utf8_eq_utf16(s: &str, units: &[u16]) -> bool {
    s.encode_utf16().eq(units.iter().copied())
}

/// Converts a UTF-8 byte cursor across preedit segments into a UTF-16 code unit offset (`-1` for none).
pub fn preedit_cursor_utf16(segments: &[Segment], byte_cursor: i32) -> i32 {
    if byte_cursor < 0 {
        return -1;
    }
    let mut rem = byte_cursor as usize;
    let mut u16_pos = 0usize;
    for seg in segments {
        let len = seg.text.len();
        let take = rem.min(len);
        let mut end = take;
        while end > 0 && !seg.text.is_char_boundary(end) {
            end -= 1;
        }
        u16_pos += utf16_len(&seg.text[..end]);
        rem -= take;
        if rem == 0 {
            break;
        }
    }
    u16_pos as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_cjk_and_emoji_roundtrip() {
        for sample in [
            "",
            "hello world",
            "你好，世界！",
            "日本語のテスト",
            "hi 👋🏻🌍🎉 end",
            &"a".repeat(300),
            &"😀".repeat(200),
        ] {
            let mut captured = Vec::new();
            with_utf16(sample, |u| captured.extend_from_slice(u));
            assert_eq!(captured.len(), utf16_len(sample));
            assert!(utf8_eq_utf16(sample, &captured));
            assert_eq!(utf16_to_string(&captured), sample);
        }
    }

    #[test]
    fn unpaired_surrogate_becomes_replacement_char() {
        let bad = [b'a' as u16, 0xD800, b'b' as u16];
        assert_eq!(utf16_to_string(&bad), "a\u{FFFD}b");
        assert!(!utf8_eq_utf16("a\u{FFFD}b", &bad));
    }

    #[test]
    fn preedit_cursor_counts_utf16_units_across_segments() {
        let segs = vec![
            Segment::new("你好", true, true), // 6 bytes, 2 u16
            Segment::new("😀a", true, false), // 5 bytes, 3 u16 (surrogate pair + 'a')
        ];
        assert_eq!(preedit_cursor_utf16(&segs, -1), -1);
        assert_eq!(preedit_cursor_utf16(&segs, 0), 0);
        assert_eq!(preedit_cursor_utf16(&segs, 3), 1); // after '你'
        assert_eq!(preedit_cursor_utf16(&segs, 6), 2); // after "你好"
        assert_eq!(preedit_cursor_utf16(&segs, 10), 4); // after "你好😀"
        assert_eq!(preedit_cursor_utf16(&segs, 11), 5); // after "你好😀a"
    }
}
