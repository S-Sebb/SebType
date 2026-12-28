//! Puts a PC Rime userdb into a FUTO Keyboard settings backup, so its learned words carry over.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;

const PREFIX: &str = "rime/user/rime_ice.userdb/";
const SKIP_DB_FILES: &[&str] = &["LOCK", "LOG", "LOG.old"];

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new() -> io::Result<Self> {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        #[cfg(unix)]
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        #[cfg(not(unix))]
        let builder = DirBuilder::new();
        for _ in 0..128 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("sebtype-userdb-futo-{pid}-{nanos:x}-{n}"));
            match builder.create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to create unique temporary directory after 128 attempts",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_dir_skip_lock(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "LOCK" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let meta = entry.file_type()?;
        if meta.is_dir() {
            copy_dir_skip_lock(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal pure-Rust ZIP reader & writer (using flate2 + crc32fast)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub name: String,
    pub data: Vec<u8>,
    pub mod_time: u16,
    pub mod_date: u16,
    pub external_attr: u32,
}

fn read_u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

pub fn read_zip(bytes: &[u8]) -> Result<Vec<ZipEntry>, String> {
    if bytes.len() < 22 {
        return Err("ZIP file too short".to_string());
    }
    // Locate End of Central Directory (0x06054b50) searching backwards within max comment length.
    let min_pos = bytes.len().saturating_sub(22 + 65535);
    let mut eocd_pos = None;
    for pos in (min_pos..=bytes.len() - 22).rev() {
        if read_u32_le(bytes, pos) == 0x0605_4b50 {
            let comment_len = read_u16_le(bytes, pos + 20) as usize;
            if pos + 22 + comment_len == bytes.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
    }
    let eocd = eocd_pos.ok_or_else(|| "missing ZIP EOCD signature".to_string())?;
    let total_entries = read_u16_le(bytes, eocd + 10) as usize;
    let cd_offset = read_u32_le(bytes, eocd + 16) as usize;

    let mut entries = Vec::with_capacity(total_entries);
    let mut pos = cd_offset;
    for _ in 0..total_entries {
        if pos + 46 > bytes.len() || read_u32_le(bytes, pos) != 0x0201_4b50 {
            return Err(format!("corrupt ZIP central directory at offset {pos}"));
        }
        let method = read_u16_le(bytes, pos + 10);
        let mod_time = read_u16_le(bytes, pos + 12);
        let mod_date = read_u16_le(bytes, pos + 14);
        let expected_crc = read_u32_le(bytes, pos + 16);
        let comp_size = read_u32_le(bytes, pos + 20) as usize;
        let name_len = read_u16_le(bytes, pos + 28) as usize;
        let extra_len = read_u16_le(bytes, pos + 30) as usize;
        let comment_len = read_u16_le(bytes, pos + 32) as usize;
        let external_attr = read_u32_le(bytes, pos + 38);
        let local_offset = read_u32_le(bytes, pos + 42) as usize;

        if pos + 46 + name_len + extra_len + comment_len > bytes.len() {
            return Err("truncated ZIP central directory entry".to_string());
        }
        let name = String::from_utf8(bytes[pos + 46..pos + 46 + name_len].to_vec())
            .map_err(|e| format!("non-UTF-8 ZIP entry name: {e}"))?;
        pos += 46 + name_len + extra_len + comment_len;

        if local_offset + 30 > bytes.len() || read_u32_le(bytes, local_offset) != 0x0403_4b50 {
            return Err(format!("corrupt ZIP local header for '{name}'"));
        }
        let l_name_len = read_u16_le(bytes, local_offset + 26) as usize;
        let l_extra_len = read_u16_le(bytes, local_offset + 28) as usize;
        let data_start = local_offset + 30 + l_name_len + l_extra_len;
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or_else(|| "ZIP entry size overflow".to_string())?;
        if data_end > bytes.len() {
            return Err(format!("truncated ZIP entry data for '{name}'"));
        }
        let comp = &bytes[data_start..data_end];
        let data = match method {
            0 => comp.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(comp);
                let mut out = Vec::new();
                dec.read_to_end(&mut out)
                    .map_err(|e| format!("deflate decode failed for '{name}': {e}"))?;
                out
            }
            m => {
                return Err(format!(
                    "unsupported ZIP compression method {m} for '{name}'"
                ))
            }
        };
        let actual_crc = crc32fast::hash(&data);
        if actual_crc != expected_crc {
            return Err(format!(
                "CRC32 mismatch for '{name}': expected {expected_crc:#010x}, got {actual_crc:#010x}"
            ));
        }
        entries.push(ZipEntry {
            name,
            data,
            mod_time,
            mod_date,
            external_attr,
        });
    }
    Ok(entries)
}

pub fn write_zip(entries: &[ZipEntry]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for entry in entries {
        let local_offset = u32::try_from(out.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "ZIP archive exceeds 4 GiB offset limit",
            )
        })?;
        let crc = crc32fast::hash(&entry.data);
        let uncomp_len = u32::try_from(entry.data.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "ZIP entry '{}' exceeds 4 GiB uncompressed limit",
                    entry.name
                ),
            )
        })?;
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&entry.data)?;
        let comp = enc.finish()?;
        let comp_len = u32::try_from(comp.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("ZIP entry '{}' exceeds 4 GiB compressed limit", entry.name),
            )
        })?;
        let name_bytes = entry.name.as_bytes();
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("ZIP entry name '{}' exceeds 65535 bytes", entry.name),
            )
        })?;
        let utf8_flag: u16 = 0x0800;

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&utf8_flag.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes()); // deflate
        out.extend_from_slice(&entry.mod_time.to_le_bytes());
        out.extend_from_slice(&entry.mod_date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&uncomp_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&comp);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&utf8_flag.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes()); // deflate
        central.extend_from_slice(&entry.mod_time.to_le_bytes());
        central.extend_from_slice(&entry.mod_date.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp_len.to_le_bytes());
        central.extend_from_slice(&uncomp_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        central.extend_from_slice(&entry.external_attr.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = u32::try_from(out.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "ZIP central directory offset exceeds 4 GiB limit",
        )
    })?;
    let cd_size = u32::try_from(central.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "ZIP central directory exceeds 4 GiB limit",
        )
    })?;
    let count = u16::try_from(entries.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "ZIP archive exceeds 65535 entries",
        )
    })?;
    out.extend_from_slice(&central);

    // End of central directory
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let pid = std::process::id();
    let stem = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_else(|| "out".into());
    for _ in 0..128 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{stem}.tmp-{pid}-{nanos:x}-{n}"));
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let res = (|| -> io::Result<()> {
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp_path, path)
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        return res;
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to create unique temporary output file after 128 attempts",
    ))
}

/// Replace `rime/user/rime_ice.userdb/*` inside `backup_zip` with files from `uncompressed_dir`.
pub fn splice_userdb_into_backup(
    backup_zip: &Path,
    uncompressed_dir: &Path,
    out_zip: &Path,
) -> Result<(), String> {
    let raw = fs::read(backup_zip).map_err(|e| format!("{}: {e}", backup_zip.display()))?;
    let mut entries: Vec<ZipEntry> = read_zip(&raw)?
        .into_iter()
        .filter(|e| !e.name.starts_with(PREFIX))
        .collect();

    let mut db_files: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(uncompressed_dir)
        .map_err(|e| format!("{}: {e}", uncompressed_dir.display()))?
    {
        let entry = entry.map_err(|e| format!("{}: {e}", uncompressed_dir.display()))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if !SKIP_DB_FILES.contains(&name.as_str()) {
            db_files.push((name, entry.path()));
        }
    }
    db_files.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, path) in db_files {
        let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        entries.push(ZipEntry {
            name: format!("{PREFIX}{name}"),
            data,
            mod_time: 0,
            mod_date: 0x0021, // 1980-01-01
            external_attr: 0o644 << 16,
        });
    }

    let bytes = write_zip(&entries).map_err(|e| e.to_string())?;
    write_atomic(out_zip, &bytes).map_err(|e| format!("{}: {e}", out_zip.display()))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// LevelDB dynamic loader (Unix: libleveldb.so.1)
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod leveldb {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int, c_uchar, c_void};
    use std::path::Path;

    struct Lib {
        handle: *mut c_void,
        options_create: unsafe extern "C" fn() -> *mut c_void,
        options_destroy: unsafe extern "C" fn(*mut c_void),
        options_set_create_if_missing: unsafe extern "C" fn(*mut c_void, c_uchar),
        options_set_compression: unsafe extern "C" fn(*mut c_void, c_int),
        open: unsafe extern "C" fn(*mut c_void, *const c_char, *mut *mut c_char) -> *mut c_void,
        close: unsafe extern "C" fn(*mut c_void),
        readoptions_create: unsafe extern "C" fn() -> *mut c_void,
        readoptions_destroy: unsafe extern "C" fn(*mut c_void),
        writeoptions_create: unsafe extern "C" fn() -> *mut c_void,
        writeoptions_destroy: unsafe extern "C" fn(*mut c_void),
        put: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *const c_char,
            usize,
            *const c_char,
            usize,
            *mut *mut c_char,
        ),
        create_iterator: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void,
        iter_seek_to_first: unsafe extern "C" fn(*mut c_void),
        iter_valid: unsafe extern "C" fn(*mut c_void) -> c_uchar,
        iter_next: unsafe extern "C" fn(*mut c_void),
        iter_key: unsafe extern "C" fn(*mut c_void, *mut usize) -> *const c_char,
        iter_value: unsafe extern "C" fn(*mut c_void, *mut usize) -> *const c_char,
        iter_get_error: unsafe extern "C" fn(*mut c_void, *mut *mut c_char),
        iter_destroy: unsafe extern "C" fn(*mut c_void),
        free: unsafe extern "C" fn(*mut c_void),
    }

    impl Drop for Lib {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    libc::dlclose(self.handle);
                }
            }
        }
    }

    unsafe fn sym<T>(handle: *mut c_void, name: &str) -> Result<T, String> {
        let cname = CString::new(name).unwrap();
        let ptr = libc::dlsym(handle, cname.as_ptr());
        if ptr.is_null() {
            return Err(format!("missing symbol '{name}' in libleveldb.so.1"));
        }
        Ok(std::mem::transmute_copy(&ptr))
    }

    impl Lib {
        fn load() -> Result<Self, String> {
            let libname = CString::new("libleveldb.so.1").unwrap();
            let handle =
                unsafe { libc::dlopen(libname.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if handle.is_null() {
                let err = unsafe {
                    let p = libc::dlerror();
                    if p.is_null() {
                        "unknown error".to_string()
                    } else {
                        CStr::from_ptr(p).to_string_lossy().into_owned()
                    }
                };
                return Err(format!(
                    "failed to load libleveldb.so.1 (install leveldb): {err}"
                ));
            }
            unsafe {
                Ok(Self {
                    handle,
                    options_create: sym(handle, "leveldb_options_create")?,
                    options_destroy: sym(handle, "leveldb_options_destroy")?,
                    options_set_create_if_missing: sym(
                        handle,
                        "leveldb_options_set_create_if_missing",
                    )?,
                    options_set_compression: sym(handle, "leveldb_options_set_compression")?,
                    open: sym(handle, "leveldb_open")?,
                    close: sym(handle, "leveldb_close")?,
                    readoptions_create: sym(handle, "leveldb_readoptions_create")?,
                    readoptions_destroy: sym(handle, "leveldb_readoptions_destroy")?,
                    writeoptions_create: sym(handle, "leveldb_writeoptions_create")?,
                    writeoptions_destroy: sym(handle, "leveldb_writeoptions_destroy")?,
                    put: sym(handle, "leveldb_put")?,
                    create_iterator: sym(handle, "leveldb_create_iterator")?,
                    iter_seek_to_first: sym(handle, "leveldb_iter_seek_to_first")?,
                    iter_valid: sym(handle, "leveldb_iter_valid")?,
                    iter_next: sym(handle, "leveldb_iter_next")?,
                    iter_key: sym(handle, "leveldb_iter_key")?,
                    iter_value: sym(handle, "leveldb_iter_value")?,
                    iter_get_error: sym(handle, "leveldb_iter_get_error")?,
                    iter_destroy: sym(handle, "leveldb_iter_destroy")?,
                    free: sym(handle, "leveldb_free")?,
                })
            }
        }

        fn open_db(&self, path: &Path, create: bool) -> Result<*mut c_void, String> {
            let cpath = CString::new(path.to_string_lossy().as_bytes())
                .map_err(|_| format!("invalid path: {}", path.display()))?;
            unsafe {
                let opt = (self.options_create)();
                (self.options_set_create_if_missing)(opt, u8::from(create));
                (self.options_set_compression)(opt, 0);
                let mut err: *mut c_char = std::ptr::null_mut();
                let db = (self.open)(opt, cpath.as_ptr(), &mut err);
                (self.options_destroy)(opt);
                if !err.is_null() {
                    let msg = CStr::from_ptr(err).to_string_lossy().into_owned();
                    (self.free)(err as *mut c_void);
                    return Err(format!("{}: {msg}", path.display()));
                }
                if db.is_null() {
                    return Err(format!("{}: leveldb_open returned null", path.display()));
                }
                Ok(db)
            }
        }
    }

    pub fn copy_uncompressed(src: &Path, dst: &Path) -> Result<usize, String> {
        let lib = Lib::load()?;
        let sdb = lib.open_db(src, false)?;
        let ddb = match lib.open_db(dst, true) {
            Ok(d) => d,
            Err(e) => {
                unsafe { (lib.close)(sdb) };
                return Err(e);
            }
        };
        let mut count = 0usize;
        let mut res = Ok(());
        unsafe {
            let ro = (lib.readoptions_create)();
            let wo = (lib.writeoptions_create)();
            let it = (lib.create_iterator)(sdb, ro);
            (lib.iter_seek_to_first)(it);
            while (lib.iter_valid)(it) != 0 {
                let mut kl: usize = 0;
                let mut vl: usize = 0;
                let kp = (lib.iter_key)(it, &mut kl);
                let vp = (lib.iter_value)(it, &mut vl);
                let mut err: *mut c_char = std::ptr::null_mut();
                (lib.put)(ddb, wo, kp, kl, vp, vl, &mut err);
                if !err.is_null() {
                    let msg = CStr::from_ptr(err).to_string_lossy().into_owned();
                    (lib.free)(err as *mut c_void);
                    res = Err(msg);
                    break;
                }
                count += 1;
                (lib.iter_next)(it);
            }
            if res.is_ok() {
                let mut err: *mut c_char = std::ptr::null_mut();
                (lib.iter_get_error)(it, &mut err);
                if !err.is_null() {
                    let msg = CStr::from_ptr(err).to_string_lossy().into_owned();
                    (lib.free)(err as *mut c_void);
                    res = Err(format!("{}: {msg}", src.display()));
                }
            }
            (lib.iter_destroy)(it);
            (lib.readoptions_destroy)(ro);
            (lib.writeoptions_destroy)(wo);
            (lib.close)(sdb);
            (lib.close)(ddb);
        }
        res.map(|()| count)
    }
}

#[cfg(not(unix))]
mod leveldb {
    use std::path::Path;

    pub fn copy_uncompressed(_src: &Path, _dst: &Path) -> Result<usize, String> {
        Err("userdb-to-futo-backup requires Linux libleveldb.so.1".to_string())
    }
}

pub fn run(args: &[String]) -> i32 {
    if args.len() != 3 {
        eprintln!("Usage: sebtype-tools userdb-to-futo-backup FUTO_BACKUP USERDB_DIR OUT_BACKUP");
        return 2;
    }
    let backup = Path::new(&args[0]);
    let userdb = Path::new(&args[1]);
    let out = Path::new(&args[2]);

    let tmp = match TempDirGuard::new() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("userdb-to-futo-backup: failed to create temp dir: {e}");
            return 1;
        }
    };
    let src = tmp.path().join("src");
    let dst = tmp.path().join("rime_ice.userdb");
    if let Err(e) = copy_dir_skip_lock(userdb, &src) {
        eprintln!("userdb-to-futo-backup: copy {}: {e}", userdb.display());
        return 1;
    }
    let n = match leveldb::copy_uncompressed(&src, &dst) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("userdb-to-futo-backup: {e}");
            return 1;
        }
    };
    if let Err(e) = splice_userdb_into_backup(backup, &dst, out) {
        eprintln!("userdb-to-futo-backup: {e}");
        return 1;
    }
    println!("{}: {n} userdb records", out.display());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_roundtrip_and_splice() {
        let tmp = TempDirGuard::new().unwrap();
        let backup = tmp.path().join("in.zip");
        let db_dir = tmp.path().join("db");
        let out_zip = tmp.path().join("out.zip");
        fs::create_dir_all(&db_dir).unwrap();

        let initial = write_zip(&[
            ZipEntry {
                name: "settings.json".to_string(),
                data: b"{\"ok\":true}".to_vec(),
                mod_time: 0,
                mod_date: 0x0021,
                external_attr: 0o644 << 16,
            },
            ZipEntry {
                name: format!("{PREFIX}000001.ldb"),
                data: b"old-data".to_vec(),
                mod_time: 0,
                mod_date: 0x0021,
                external_attr: 0o644 << 16,
            },
        ])
        .unwrap();
        fs::write(&backup, initial).unwrap();

        fs::write(db_dir.join("CURRENT"), b"MANIFEST-000002\n").unwrap();
        fs::write(db_dir.join("000005.ldb"), b"new-uncompressed-data").unwrap();
        fs::write(db_dir.join("LOCK"), b"").unwrap();
        fs::write(db_dir.join("LOG"), b"log").unwrap();
        fs::write(db_dir.join("LOG.old"), b"oldlog").unwrap();

        splice_userdb_into_backup(&backup, &db_dir, &out_zip).unwrap();

        let entries = read_zip(&fs::read(&out_zip).unwrap()).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "settings.json",
                "rime/user/rime_ice.userdb/000005.ldb",
                "rime/user/rime_ice.userdb/CURRENT",
            ]
        );
        assert_eq!(entries[0].data, b"{\"ok\":true}");
        assert_eq!(entries[1].data, b"new-uncompressed-data");
        assert_eq!(entries[2].data, b"MANIFEST-000002\n");
    }

    #[test]
    fn copy_dir_skips_lock_file() {
        let tmp = TempDirGuard::new().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("LOCK"), b"locked").unwrap();
        fs::write(src.join("CURRENT"), b"ok").unwrap();
        copy_dir_skip_lock(&src, &dst).unwrap();
        assert!(!dst.join("LOCK").exists());
        assert_eq!(fs::read(dst.join("CURRENT")).unwrap(), b"ok");
    }

    #[test]
    fn temp_dir_guard_creates_exclusive_and_cleans_up() {
        let path = {
            let tmp = TempDirGuard::new().unwrap();
            let p = tmp.path().to_path_buf();
            assert!(p.is_dir());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o700);
            }
            p
        };
        assert!(!path.exists());
    }

    #[test]
    fn write_zip_rejects_oversized_entry_name() {
        let err = write_zip(&[ZipEntry {
            name: "a".repeat(u16::MAX as usize + 1),
            data: b"x".to_vec(),
            mod_time: 0,
            mod_date: 0x0021,
            external_attr: 0o644 << 16,
        }])
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("65535 bytes"));
    }

    #[test]
    fn write_atomic_overwrites_and_leaves_no_temp_files() {
        let tmp = TempDirGuard::new().unwrap();
        let target = tmp.path().join("backup.zip");
        write_atomic(&target, b"first").unwrap();
        write_atomic(&target, b"second").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second");
        let names: Vec<String> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["backup.zip".to_string()]);
    }
}
