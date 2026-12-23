//! Per-profile advisory file lock (`ProfileLock`) serializing store reloads, WAL appends,
//! compactions, saves, and forgets across processes and instances.
//!
//! Uses Rust standard library cross-platform advisory locking (`flock` on Unix, `LockFileEx` on
//! Windows) with RAII release on `Drop`.
//!
//! Apache-2.0, SebType.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

/// RAII guard for a per-profile advisory lockfile.
///
/// An empty `user_dir` yields an unlocked no-op guard for ephemeral in-memory store sessions.
pub struct ProfileLock {
    file: Option<File>,
}

impl ProfileLock {
    fn open_lock_file(lock_path: &Path) -> io::Result<File> {
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(lock_path)
    }

    /// Acquires an exclusive advisory lock at `<user_dir>/<lock_name>`, creating `user_dir` if it
    /// does not yet exist. Returns a no-op guard if `user_dir` is empty.
    pub fn acquire(user_dir: impl AsRef<Path>, lock_name: &str) -> io::Result<Self> {
        let dir = user_dir.as_ref();
        if dir.as_os_str().is_empty() {
            return Ok(Self { file: None });
        }
        let lock_path = dir.join(lock_name);
        let file = Self::open_lock_file(&lock_path).or_else(|_| {
            fs::create_dir_all(dir)?;
            Self::open_lock_file(&lock_path)
        })?;
        file.lock()?;
        Ok(Self { file: Some(file) })
    }

    /// Acquires an exclusive advisory lock only if `user_dir` already exists.
    ///
    /// Returns a no-op guard if `user_dir` is empty or does not exist, or an error if `user_dir`
    /// exists and is not a directory. Useful for read-only `reload()` paths that must not create
    /// empty profile directories on disk.
    pub fn acquire_existing(user_dir: impl AsRef<Path>, lock_name: &str) -> io::Result<Self> {
        let dir = user_dir.as_ref();
        if dir.as_os_str().is_empty() || !dir.exists() {
            return Ok(Self { file: None });
        }
        if !dir.is_dir() {
            return Err(io::Error::other("user_dir is not a directory"));
        }
        let file = Self::open_lock_file(&dir.join(lock_name))?;
        file.lock()?;
        Ok(Self { file: Some(file) })
    }

    /// Non-blocking variant of [`Self::acquire`]. Returns `Ok(None)` if another handle currently
    /// holds the lock, or `Ok(Some(guard))` on success.
    pub fn try_acquire(user_dir: impl AsRef<Path>, lock_name: &str) -> io::Result<Option<Self>> {
        let dir = user_dir.as_ref();
        if dir.as_os_str().is_empty() {
            return Ok(Some(Self { file: None }));
        }
        let lock_path = dir.join(lock_name);
        let file = Self::open_lock_file(&lock_path).or_else(|_| {
            fs::create_dir_all(dir)?;
            Self::open_lock_file(&lock_path)
        })?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { file: Some(file) })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    /// Returns `true` when this guard holds an active OS lockfile.
    pub fn is_locked(&self) -> bool {
        self.file.is_some()
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        if let Some(ref f) = self.file {
            let _ = f.unlock();
        }
    }
}
