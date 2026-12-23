//! Safe file reading and crash-safe atomic write (`<path>.tmp` + fsync + rename).
//!
//! Callers serialize concurrent writes to the same profile file via [`super::ProfileLock`],
//! allowing deterministic `<path>.tmp` naming so `forget()` can also clean up crashed temp files.
//!
//! Apache-2.0, SebType.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Reads `path` as raw bytes, returning `Ok(None)` when the file does not exist and `Err` for
/// directories or any other I/O failure so callers can fail closed without clobbering state.
pub fn read_file_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    if path.is_dir() {
        return Err(io::Error::other("path is a directory"));
    }
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Returns the sibling staging path `<path>.tmp` used by [`atomic_write_bytes`].
pub fn temp_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn rename_replace(tmp: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        // On Windows, `fs::rename` calls `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING)`.
        // Retry briefly if an AV scanner or indexer transiently holds a sharing lock on `dst`.
        const ERROR_ACCESS_DENIED: i32 = 5;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let mut last_err = None;
        for attempt in 0..4u32 {
            match fs::rename(tmp, dst) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let retryable = matches!(
                        e.raw_os_error(),
                        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                    );
                    last_err = Some(e);
                    if !retryable || attempt == 3 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5u64 << attempt));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("rename failed")))
    }
    #[cfg(not(windows))]
    {
        fs::rename(tmp, dst)
    }
}

/// Atomically writes `data` to `path` via `<path>.tmp`, `flush` + `sync_all`, and rename.
/// Always removes the temporary file if any step fails.
pub fn atomic_write_bytes(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = temp_path_for(path);
    let write_res = (|| -> io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = rename_replace(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Convenience wrapper around [`atomic_write_bytes`] for UTF-8 strings.
pub fn atomic_write_str(path: &Path, data: &str) -> io::Result<()> {
    atomic_write_bytes(path, data.as_bytes())
}
