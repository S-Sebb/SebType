//! Shared persistence primitives for engine user stores: advisory profile locks, atomic writes,
//! deterministic clock/timestamp validation, `.forgotten` watermark files, WAL crash-tail recovery,
//! and strict TSV parsers.
//!
//! Zero external dependencies. Apache-2.0, SebType.

pub mod atomic;
pub mod clock;
pub mod forgotten;
pub mod lock;
pub mod wal;

pub use atomic::{atomic_write_bytes, atomic_write_str, read_file_bytes, temp_path_for};
pub use clock::{
    clamp_timestamp, is_valid_timestamp, max_valid_timestamp, now_sec, now_unix_sec,
    system_now_sec, StoreClock, EARLIEST_VALID_TIMESTAMP, MAX_FUTURE_SKEW_SECS,
};
pub use forgotten::ForgottenState;
pub use lock::ProfileLock;
pub use wal::{append_wal_line, complete_lines};

/// Parses a signed 64-bit decimal integer, rejecting empty strings and leading `'+'`.
pub fn parse_i64_strict(s: &str) -> Option<i64> {
    if s.is_empty() || s.starts_with('+') {
        return None;
    }
    s.parse::<i64>().ok()
}

/// Parses a signed 32-bit decimal integer, rejecting empty strings and leading `'+'`.
pub fn parse_i32_strict(s: &str) -> Option<i32> {
    if s.is_empty() || s.starts_with('+') {
        return None;
    }
    s.parse::<i32>().ok()
}

/// Returns `true` if `s` contains TSV/line-breaking control characters (`\t`, `\n`, `\r`, or NUL).
pub fn has_control_char(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'\t' | b'\n' | b'\r' | 0))
}

/// Strips `\t`, `\r`, and `\n` so a string is safe to serialize as a single TSV column.
pub fn sanitize_tsv_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if !matches!(c, '\t' | '\r' | '\n') {
            out.push(c);
        }
    }
    out
}

/// Trims leading and trailing ASCII whitespace (`' '`, `'\t'`, `'\r'`, `'\n'`).
pub fn trim_ascii_ws(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}
