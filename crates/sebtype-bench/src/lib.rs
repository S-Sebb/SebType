//! Shared helpers for SebType's offline evaluation harnesses and LM parity binaries (#870).
//! Uses only workspace crates and workspace-locked serde_json. Apache-2.0, SebType.

pub mod difflib;
pub mod en_score;
pub mod english;
pub mod ja_score;
pub mod perf_reference;
pub mod perf_tools;
pub mod py_compat;
pub mod zh_dict_meta;
pub mod zh_score;
pub mod zh_tools;

use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use sebtype_core::{KeyRect, Layout};

/// Splits `s` on `sep`, preserving a trailing empty field when `s` ends with `sep`,
/// and returning an empty Vec for an empty string (matching the C++ harness `split()`).
pub fn split_fields(s: &str, sep: char) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(sep).map(ToOwned::to_owned).collect()
}

/// Unescapes literal `\n` sequences into actual newline characters.
pub fn unescape_newlines(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'n' {
            out.push('\n');
            i += 2;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Pops up to `n` trailing Unicode scalar values (UTF-8 characters) from `s`.
pub fn pop_utf8_chars(s: &str, n: usize) -> String {
    let mut out = s.to_owned();
    for _ in 0..n {
        if out.pop().is_none() {
            break;
        }
    }
    out
}

/// Returns peak resident set size in kB from `/proc/self/status` (`VmHWM:`), or `0` on non-Linux.
pub fn peak_rss_kb() -> i64 {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            if let Some(tok) = rest.split_whitespace().next() {
                if let Ok(v) = tok.parse::<i64>() {
                    return v;
                }
            }
        }
    }
    0
}

/// JSON string escaping matching `zhbench`'s `jsonEscape`.
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// JSON float formatting matching `zhbench`'s `jsonFloat` (quotes NaN / +/-inf for `tune.py`).
pub fn json_float(v: f32) -> String {
    if v.is_nan() {
        return "\"nan\"".to_owned();
    }
    if v.is_infinite() {
        return if v.is_sign_negative() {
            "\"-inf\"".to_owned()
        } else {
            "\"inf\"".to_owned()
        };
    }
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    format!("{}", v)
}

/// Reads an English keyboard `layout.tsv` file into `sebtype_core::Layout`.
pub fn read_layout(path: &Path) -> io::Result<Layout> {
    let file = fs::File::open(path)?;
    let reader = BufReader::new(file);
    let mut layout = Layout::default();
    for line_res in reader.lines() {
        let line = line_res?;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(name) = parts.next() else {
            continue;
        };
        let x: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let y: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let width: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let height: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        layout.width = layout.width.max(x + width);
        layout.height = layout.height.max(y + height);
        if name == "space" || name.len() == 1 {
            let code = if name == "space" {
                ' ' as u32
            } else {
                name.as_bytes()[0] as u32
            };
            layout.keys.push(KeyRect {
                code,
                x,
                y,
                width,
                height,
            });
        }
    }
    Ok(layout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_fields_preserves_trailing_empty() {
        assert_eq!(split_fields("", '\t'), Vec::<String>::new());
        assert_eq!(split_fields("a\tb\t", '\t'), vec!["a", "b", ""]);
        assert_eq!(split_fields("\t\t", '\t'), vec!["", "", ""]);
        assert_eq!(split_fields("a\tb\tc", '\t'), vec!["a", "b", "c"]);
    }

    #[test]
    fn unescape_newlines_handles_utf8_and_escapes() {
        assert_eq!(unescape_newlines("你好\\n世界"), "你好\n世界");
        assert_eq!(unescape_newlines("line1\\n\\nline2"), "line1\n\nline2");
        assert_eq!(unescape_newlines("trailing\\"), "trailing\\");
    }

    #[test]
    fn pop_utf8_chars_removes_trailing_chars() {
        assert_eq!(pop_utf8_chars("今天天气很好", 2), "今天天气");
        assert_eq!(pop_utf8_chars("a", 2), "");
        assert_eq!(pop_utf8_chars("", 2), "");
    }

    #[test]
    fn json_escape_and_float() {
        assert_eq!(
            json_escape("a\"b\\c\n\t\x01"),
            "\"a\\\"b\\\\c\\n\\t\\u0001\""
        );
        assert_eq!(json_float(f32::NAN), "\"nan\"");
        assert_eq!(json_float(f32::INFINITY), "\"inf\"");
        assert_eq!(json_float(f32::NEG_INFINITY), "\"-inf\"");
        assert_eq!(json_float(-1.5), "-1.5");
    }

    #[test]
    fn read_layout_parses_repo_layout() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../android/test/english/layout.tsv");
        if path.is_file() {
            let layout = read_layout(&path).expect("read layout.tsv");
            assert!(layout.width > 0 && layout.height > 0);
            assert!(layout.keys.iter().any(|k| k.code == b'a' as u32));
            assert!(layout.keys.iter().any(|k| k.code == b' ' as u32));
        }
    }
}
