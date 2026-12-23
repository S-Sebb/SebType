//! Per-device `.forgotten` watermark persistence shared by Chinese Pinyin, Wubi 86, and Japanese
//! learning stores.
//!
//! File format (UTF-8, optional leading BOM):
//! - Line 1: `<here_unix_sec>`
//! - Lines 2..: `<device_id>\t<device_unix_sec>`
//!
//! Apache-2.0, SebType.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use super::atomic::{atomic_write_str, read_file_bytes};
use super::clock::max_valid_timestamp;
use super::{parse_i64_strict, sanitize_tsv_field};

/// Per-profile and per-synced-device forget watermarks (Unix seconds).
///
/// Entries with `last_time <= watermark` are treated as forgotten so synced devices cannot revive
/// cleared history.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForgottenState {
    pub here: i64,
    pub devices: BTreeMap<String, i64>,
}

impl ForgottenState {
    /// Parses a UTF-8 `.forgotten` text payload.
    pub fn parse(content: &str) -> Self {
        Self::parse_bytes(content.as_bytes())
    }

    /// Parses raw `.forgotten` bytes line-by-line, stripping an optional UTF-8 BOM, ignoring
    /// malformed/non-UTF-8 lines, and rejecting negative or poisoned `i64::MAX` timestamps.
    pub fn parse_bytes(mut content: &[u8]) -> Self {
        let mut st = Self::default();
        if let Some(rest) = content.strip_prefix(b"\xEF\xBB\xBF") {
            content = rest;
        }
        let mut first = true;
        let mut pos = 0usize;
        while pos < content.len() {
            let (raw_line, next_pos) = match content[pos..].iter().position(|&b| b == b'\n') {
                Some(rel) => (&content[pos..pos + rel], pos + rel + 1),
                None => (&content[pos..], content.len()),
            };
            pos = next_pos;
            let raw_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            let Ok(line) = std::str::from_utf8(raw_line) else {
                first = false;
                continue;
            };
            if first {
                first = false;
                if let Some(t) = parse_i64_strict(line) {
                    if t >= 0 && t != i64::MAX {
                        st.here = t;
                    }
                }
            } else if let Some((dev, ts)) = line.split_once('\t') {
                if !dev.is_empty() {
                    if let Some(t) = parse_i64_strict(ts) {
                        if t >= 0 && t != i64::MAX {
                            st.devices.insert(dev.to_owned(), t);
                        }
                    }
                }
            }
        }
        st
    }

    /// Formats the watermark state deterministically (sorted by device id).
    pub fn format(&self) -> String {
        let mut out = format!("{}\n", self.here);
        for (dev, t) in &self.devices {
            out.push_str(&sanitize_tsv_field(dev));
            out.push('\t');
            out.push_str(&t.to_string());
            out.push('\n');
        }
        out
    }

    /// Loads a `.forgotten` file from disk. Returns `Ok(None)` if missing or empty, `Ok(Some(st))`
    /// if present, and `Err` on non-NotFound I/O failures.
    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        match read_file_bytes(path)? {
            Some(bytes) if !bytes.is_empty() => Ok(Some(Self::parse_bytes(&bytes))),
            _ => Ok(None),
        }
    }

    /// Atomically persists this watermark state to `path`.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        atomic_write_str(path, &self.format())
    }

    /// Clears poisoned timestamps (`< 0`, `i64::MAX`, or beyond `now + MAX_FUTURE_SKEW_SECS`).
    pub fn sanitize(&mut self, now: i64) {
        let max_stamp = max_valid_timestamp(now);
        if self.here < 0 || self.here == i64::MAX || (now > 0 && self.here >= max_stamp) {
            self.here = 0;
        }
        self.devices
            .retain(|_, &mut t| t >= 0 && t != i64::MAX && (now <= 0 || t < max_stamp));
    }

    /// Merges higher watermarks from `other` into `self`, optionally filtering out timestamps
    /// exceeding `max_valid_time` (inclusive when `strict_lt` is `false`, strict `<` when `true`).
    pub fn merge_from(&mut self, other: &Self, now: i64, strict_lt: bool) {
        let max_stamp = max_valid_timestamp(now);
        let ok = |t: i64| -> bool {
            if t < 0 || t == i64::MAX {
                return false;
            }
            if now <= 0 {
                return true;
            }
            if strict_lt {
                t < max_stamp
            } else {
                t <= max_stamp
            }
        };
        if ok(other.here) {
            self.here = self.here.max(other.here);
        }
        for (dev, &t) in &other.devices {
            if t > 0 && ok(t) {
                let slot = self.devices.entry(dev.clone()).or_insert(0);
                *slot = (*slot).max(t);
            }
        }
    }
}
