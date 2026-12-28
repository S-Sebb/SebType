//! Shared platform-agnostic SebType client logic (#923):
//!
//! - [`conf`]: `sebtype.conf` INI parser & writer
//! - [`rime`] & [`mozc`]: Chinese (Pinyin / Wubi 86) & Japanese word stores, learned-word stores,
//!   and legacy Rime/Mozc file formats
//! - [`leveldb`], [`patch`], [`proto`], [`migrate`]: one-time legacy data readers & migration helpers
//! - [`backup`]: JSON settings export/import schema & backward-compatible migration
//! - [`sync`] & [`sync_client`]: `/v1/files` HTTP sync wire protocol, transport trait
//!   ([`sync_client::HttpTransport`]), 3-way conflict-free merge, and sync state helpers
//! - [`update`] & [`sha256`]: GitHub release metadata/notes parsing, version comparison, update
//!   state, and pure-Rust FIPS 180-4 SHA-256
//!
//! Zero UI, desktop-keyring, or OS-subprocess dependencies so both PC (`pc/configurator`) and
//! Android (`sebtype-jni`) share one pure-Rust implementation.

#![forbid(unsafe_code)]

pub mod backup;
pub mod conf;
pub mod import;
pub mod leveldb;
pub mod migrate;
pub mod mozc;
pub mod patch;
pub mod proto;
pub mod rime;
pub mod sha256;
pub mod sync;
pub mod sync_client;
pub mod update;

use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

/// The candidate window's look, as the platform draws it (page size is in [`rime::Chinese`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Candidates {
    pub vertical: bool,
    pub font_size: i32,
    pub picnic: bool,
    /// 中文's pinyin in a row at the window's top (#447); off, it is in the app's text.
    pub pinyin_row: bool,
}

impl Default for Candidates {
    fn default() -> Self {
        Candidates {
            vertical: false,
            font_size: 0,
            picnic: false,
            pinyin_row: true,
        }
    }
}

/// Writes `data` unless the file already holds it; returns `true` when it wrote.
/// Writes atomically through a unique temporary file (created with owner-only `0600` permissions
/// on Unix) renamed over `path`, so concurrent or interrupted writes leave the old file whole
/// and never leave stale temp files on error.
pub fn write_file(path: &Path, data: impl AsRef<[u8]>) -> io::Result<bool> {
    let data = data.as_ref();
    if fs::read(path).ok().as_deref() == Some(data) {
        return Ok(false);
    }
    sync_client::write_file_atomic(path, data)?;
    Ok(true)
}

/// Puts `new` at `i` as the only entry of its word: a word edited into one already there takes that
/// one's place. `remove` takes out the duplicates.
pub fn put_in_place<T>(
    all: &mut Vec<T>,
    mut i: usize,
    new: T,
    same: impl Fn(&T, &T) -> bool,
    mut remove: impl FnMut(&mut Vec<T>, usize),
) {
    let Some(slot) = all.get_mut(i) else {
        return;
    };
    *slot = new;
    while let Some(j) = (0..all.len()).find(|&j| j != i && same(&all[j], &all[i])) {
        remove(all, j);
        i -= usize::from(j < i);
    }
}

/// Standard RFC 4648 base64 encoder (used for HTTP Basic auth headers across PC and Android).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn write_file_skips_unchanged_and_cleans_up_temp_on_error() {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "sebtype-client-write-file-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let target = root.join("conf.ini");
        assert!(write_file(&target, b"v1").unwrap());
        assert_eq!(fs::read(&target).unwrap(), b"v1");
        assert!(!write_file(&target, b"v1").unwrap());
        assert!(write_file(&target, b"v2").unwrap());
        assert_eq!(fs::read(&target).unwrap(), b"v2");

        // Attempting to rename over an existing directory fails and must not leak a temp file.
        let dir_target = root.join("as-dir");
        fs::create_dir_all(&dir_target).unwrap();
        assert!(write_file(&dir_target, b"data").is_err());
        let left: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "leaked temp files: {left:?}");

        let _ = fs::remove_dir_all(&root);
    }
}
