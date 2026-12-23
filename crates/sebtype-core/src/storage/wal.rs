//! Crash-safe line-oriented WAL append utility with automatic truncated-tail recovery.
//!
//! Apache-2.0, SebType.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Iterates over complete `'\n'`-terminated lines in `content`, stripping any trailing `'\r'` and
/// ignoring any trailing unterminated fragment so torn WAL appends are safely skipped.
pub fn complete_lines(content: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = content;
    std::iter::from_fn(move || {
        let nl = rest.iter().position(|&b| b == b'\n')?;
        let raw = &rest[..nl];
        rest = &rest[nl + 1..];
        Some(raw.strip_suffix(b"\r").unwrap_or(raw))
    })
}

/// Appends a single record line to a newline-delimited WAL file (callers should hold a
/// [`super::ProfileLock`]).
///
/// If a previous crash truncated the WAL mid-line without a trailing `'\n'`, this function
/// truncates the file back to the last complete `'\n'` before writing so the damaged partial tail
/// is neither concatenated onto the new record nor accidentally parsed.
pub fn append_wal_line(path: &Path, line: &str) -> io::Result<()> {
    let open_wal = || {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
    };
    let mut f = open_wal().or_else(|_| {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        open_wal()
    })?;

    let len = f.seek(SeekFrom::End(0))?;
    if len > 0 {
        f.seek(SeekFrom::End(-1))?;
        let mut last = [0u8; 1];
        f.read_exact(&mut last)?;
        if last[0] != b'\n' {
            let mut trim_to = 0u64;
            let mut pos = len;
            let mut chunk = [0u8; 4096];
            while pos > 0 {
                let read_len = pos.min(chunk.len() as u64) as usize;
                pos -= read_len as u64;
                f.seek(SeekFrom::Start(pos))?;
                f.read_exact(&mut chunk[..read_len])?;
                if let Some(rel) = chunk[..read_len].iter().rposition(|&b| b == b'\n') {
                    trim_to = pos + rel as u64 + 1;
                    break;
                }
            }
            if trim_to < len {
                f.set_len(trim_to)?;
            }
        }
    }

    f.seek(SeekFrom::End(0))?;
    f.write_all(line.as_bytes())?;
    if !line.ends_with('\n') {
        f.write_all(b"\n")?;
    }
    f.flush()?;
    Ok(())
}
