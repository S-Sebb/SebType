// Unit tests for shared foundation modules in `sebtype-core`: `mmap`, `storage`, and `opencc`.
// Apache-2.0, SebType.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use sebtype_core::mmap::{page_size, MappedFile};
use sebtype_core::opencc::{ConvTable, CONV_HEADER_SIZE};
use sebtype_core::storage::{
    append_wal_line, atomic_write_bytes, atomic_write_str, clamp_timestamp, has_control_char,
    is_valid_timestamp, max_valid_timestamp, now_sec, parse_i32_strict, parse_i64_strict,
    read_file_bytes, sanitize_tsv_field, trim_ascii_ws, ForgottenState, ProfileLock, StoreClock,
    EARLIEST_VALID_TIMESTAMP, MAX_FUTURE_SKEW_SECS,
};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sebtype-core-test-{}-{}-{}",
            tag,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self { path: dir }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn assert_send_sync<T: Send + Sync>() {}

// --- mmap tests ---

#[test]
fn mapped_file_empty_nonempty_nonexistent_and_advise() {
    assert_send_sync::<MappedFile>();
    assert!(page_size() >= 4096 && page_size().is_power_of_two());

    let tmp = TempDir::new("mmap-basic");

    // 1. Nonexistent file fails with NotFound.
    let missing = tmp.path.join("does_not_exist.bin");
    // SAFETY: Test files in this temporary directory are not mutated while mapped.
    let err = unsafe { MappedFile::open(&missing) }.expect_err("missing file must error");
    assert_eq!(err.kind(), ErrorKind::NotFound);
    // SAFETY: Nonexistent file returns `None`.
    assert!(unsafe { MappedFile::open_region(&missing, 0, 0) }.is_none());
    // SAFETY: Nonexistent file returns `None`.
    assert!(unsafe { MappedFile::open_region_clamped(&missing, 0, 0) }.is_none());

    // 2. Empty file maps cleanly as an empty view via `open`, while dict/LM `open_region*` reject empty.
    let empty_path = tmp.path.join("empty.bin");
    fs::write(&empty_path, b"").unwrap();
    // SAFETY: `empty_path` is immutable for the lifetime of `empty`.
    let empty = unsafe { MappedFile::open(&empty_path) }.expect("empty file should open");
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
    assert_eq!(&*empty, b"");
    assert!(!empty.is_mmapped());
    empty.advise_sequential();
    empty.advise_random();
    empty.advise_willneed();
    empty.advise_dontneed();
    // SAFETY: `empty_path` is immutable during the test.
    assert!(unsafe { MappedFile::open_region(&empty_path, 0, 0) }.is_none());
    // SAFETY: `empty_path` is immutable during the test.
    assert!(unsafe { MappedFile::open_region_clamped(&empty_path, 0, 0) }.is_none());

    // 3. Non-empty file across multiple pages: deref, slice, mmapped, and all advise calls.
    let big_len = page_size() * 2 + 37;
    let payload: Vec<u8> = (0..big_len).map(|i| ((i * 31 + 7) & 0xff) as u8).collect();
    let data_path = tmp.path.join("payload.bin");
    fs::write(&data_path, &payload).unwrap();

    // SAFETY: `data_path` is not modified or truncated while `mapped` is live.
    let mapped = unsafe { MappedFile::open(&data_path) }.expect("non-empty file should map");
    assert_eq!(mapped.len(), payload.len());
    assert!(!mapped.is_empty());
    assert_eq!(mapped.as_slice(), payload.as_slice());
    assert_eq!(&*mapped, payload.as_slice());
    assert_eq!(mapped.as_ref(), payload.as_slice());
    #[cfg(any(unix, windows))]
    assert!(mapped.is_mmapped());

    mapped.advise_sequential();
    mapped.advise_random();
    mapped.advise_willneed();
    mapped.advise_dontneed();
    // File-backed bytes remain readable and identical after MADV_DONTNEED.
    assert_eq!(mapped.as_slice(), payload.as_slice());
}

#[test]
fn mapped_file_ranges_clamping_and_alignment() {
    let tmp = TempDir::new("mmap-ranges");
    let total = page_size() * 2 + 128;
    let payload: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
    let path = tmp.path.join("container.bin");
    fs::write(&path, &payload).unwrap();

    // Unaligned sub-range spanning across a page boundary.
    let off = (page_size() + 13) as u64;
    let len = 517u64;
    // SAFETY: `path` is immutable for the duration of this test.
    let slice = unsafe { MappedFile::open_range(&path, off, Some(len)) }.expect("range should map");
    assert_eq!(
        slice.as_slice(),
        &payload[off as usize..(off + len) as usize]
    );

    // `into_aligned(4)`, `into_aligned(64)`, and `into_aligned(4096)` genuinely guarantee alignment.
    let aligned4 = slice.into_aligned(4);
    assert_eq!(
        aligned4.as_slice(),
        &payload[off as usize..(off + len) as usize]
    );
    assert_eq!((aligned4.as_slice().as_ptr() as usize) % 4, 0);

    let aligned64 = aligned4.into_aligned(64);
    assert_eq!(
        aligned64.as_slice(),
        &payload[off as usize..(off + len) as usize]
    );
    assert_eq!((aligned64.as_slice().as_ptr() as usize) % 64, 0);

    let aligned4096 = aligned64.into_aligned(4096);
    assert_eq!(
        aligned4096.as_slice(),
        &payload[off as usize..(off + len) as usize]
    );
    assert_eq!((aligned4096.as_slice().as_ptr() as usize) % 4096, 0);

    // Zero-length range within file succeeds as empty.
    // SAFETY: `path` is immutable for the duration of this test.
    let zero =
        unsafe { MappedFile::open_range(&path, off, Some(0)) }.expect("zero-length range ok");
    assert!(zero.is_empty());

    // Strict `open_region` rejects out-of-bounds length, while `open_region_clamped` clamps to EOF.
    let tail_off = (total - 20) as i64;
    // SAFETY: `path` is immutable for the duration of this test.
    assert!(unsafe { MappedFile::open_region(&path, tail_off, 100) }.is_none());
    // SAFETY: `path` is immutable for the duration of this test.
    let clamped = unsafe { MappedFile::open_region_clamped(&path, tail_off, 100) }
        .expect("clamped region should succeed");
    assert_eq!(clamped.as_slice(), &payload[total - 20..]);

    // Negative offset/length rejected.
    // SAFETY: Invalid bounds return `None` before mapping.
    unsafe {
        assert!(MappedFile::open_region(&path, -1, 10).is_none());
        assert!(MappedFile::open_region(&path, 0, -1).is_none());
        assert!(MappedFile::open_region_clamped(&path, -1, 10).is_none());
        assert!(MappedFile::open_region_clamped(&path, 0, -1).is_none());
    }
}

// --- storage::ProfileLock tests ---

#[test]
fn profile_lock_contention_drop_release_and_existing_mode() {
    let tmp = TempDir::new("lock");

    // Empty dir returns unlocked no-op guard.
    let noop = ProfileLock::acquire("", "test.lock").unwrap();
    assert!(!noop.is_locked());

    // `acquire_existing` does not create a missing directory.
    let nonexistent = tmp.path.join("never_created");
    let ex_noop = ProfileLock::acquire_existing(&nonexistent, "test.lock").unwrap();
    assert!(!ex_noop.is_locked());
    assert!(!nonexistent.exists());

    // `acquire_existing` rejects a regular file path.
    let not_a_dir = tmp.path.join("regular_file");
    fs::write(&not_a_dir, b"x").unwrap();
    assert!(ProfileLock::acquire_existing(&not_a_dir, "test.lock").is_err());

    // Exclusive lock blocks `try_acquire` until dropped.
    let lock_dir = tmp.path.join("profile");
    let guard = ProfileLock::acquire(&lock_dir, "store.lock").unwrap();
    assert!(guard.is_locked());
    assert!(
        ProfileLock::try_acquire(&lock_dir, "store.lock")
            .unwrap()
            .is_none(),
        "second handle must observe lock contention"
    );

    // Cross-thread blocking acquire proceeds immediately after drop.
    let dir_clone = lock_dir.clone();
    let ready = Arc::new(Barrier::new(2));
    let ready_t = Arc::clone(&ready);
    let acquired_flag = Arc::new(AtomicU64::new(0));
    let flag_t = Arc::clone(&acquired_flag);

    let handle = thread::spawn(move || {
        ready_t.wait();
        let g2 = ProfileLock::acquire(&dir_clone, "store.lock").unwrap();
        assert!(g2.is_locked());
        flag_t.store(1, Ordering::SeqCst);
    });

    ready.wait();
    drop(guard);
    handle.join().unwrap();
    assert_eq!(acquired_flag.load(Ordering::SeqCst), 1);

    // Lock is released again after worker thread drops its guard.
    let g3 = ProfileLock::try_acquire(&lock_dir, "store.lock")
        .unwrap()
        .expect("lock must be free after drop");
    assert!(g3.is_locked());
}

// --- storage::atomic tests ---

fn count_tmp_files(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count()
}

#[test]
fn atomic_write_overwrite_parent_creation_and_error_cleanup() {
    let tmp = TempDir::new("atomic");
    let nested = tmp.path.join("a/b/state.tsv");

    atomic_write_str(&nested, "first payload\n").expect("initial atomic write");
    assert_eq!(
        read_file_bytes(&nested).unwrap().as_deref(),
        Some(b"first payload\n".as_slice())
    );
    assert_eq!(count_tmp_files(nested.parent().unwrap()), 0);

    // Overwrite with shorter content.
    atomic_write_bytes(&nested, b"v2").expect("overwrite atomic write");
    assert_eq!(
        read_file_bytes(&nested).unwrap().as_deref(),
        Some(b"v2".as_slice())
    );
    assert_eq!(count_tmp_files(nested.parent().unwrap()), 0);

    // Writing to an existing directory path must fail AND clean up its temp file.
    let dir_target = tmp.path.join("target_is_dir");
    fs::create_dir_all(&dir_target).unwrap();
    assert!(atomic_write_str(&dir_target, "should fail").is_err());
    assert_eq!(count_tmp_files(&tmp.path), 0);

    // `read_file_bytes` distinguishes missing (`Ok(None)`) from directory (`Err`).
    assert!(read_file_bytes(&tmp.path.join("missing.tsv"))
        .unwrap()
        .is_none());
    assert!(read_file_bytes(&dir_target).is_err());
}

// --- storage::clock, forgotten, wal, and TSV helper tests ---

#[test]
fn storage_clock_forgotten_wal_and_tsv_helpers() {
    let clk: StoreClock = Arc::new(|| 1_750_000_000);
    assert_eq!(now_sec(Some(&clk)), 1_750_000_000);
    assert_eq!(
        max_valid_timestamp(1_750_000_000),
        1_750_000_000 + MAX_FUTURE_SKEW_SECS
    );
    assert!(is_valid_timestamp(EARLIEST_VALID_TIMESTAMP, 1_750_000_000));
    assert!(!is_valid_timestamp(
        EARLIEST_VALID_TIMESTAMP - 1,
        1_750_000_000
    ));
    assert!(!is_valid_timestamp(
        1_750_000_000 + MAX_FUTURE_SKEW_SECS + 1,
        1_750_000_000
    ));
    assert_eq!(clamp_timestamp(i64::MAX, i64::MAX), i64::MAX);

    // Strict integer and field helpers.
    assert_eq!(parse_i64_strict("42"), Some(42));
    assert_eq!(parse_i64_strict("-5"), Some(-5));
    assert_eq!(parse_i64_strict("+5"), None);
    assert_eq!(parse_i64_strict(""), None);
    assert_eq!(parse_i32_strict("123"), Some(123));
    assert_eq!(parse_i32_strict("+123"), None);
    assert!(has_control_char("a\tb"));
    assert!(has_control_char("a\0b"));
    assert!(!has_control_char("hello world"));
    assert_eq!(sanitize_tsv_field("a\tb\rc\nd"), "abcd");
    assert_eq!(trim_ascii_ws(" \tfoo\r\n "), "foo");

    // ForgottenState BOM + invalid UTF-8 + i64::MAX rejection + round-trip + sanitize.
    let mut raw = Vec::new();
    raw.extend_from_slice(b"\xEF\xBB\xBF1750000100\r\n");
    raw.extend_from_slice(b"phone\t1750000050\n");
    raw.extend_from_slice(b"poison\t9223372036854775807\n");
    raw.extend_from_slice(b"neg\t-1\n");
    raw.extend_from_slice(b"\xFF\xFE\t1750000000\n");
    raw.extend_from_slice(b"tablet\t1750000200\n");
    let mut st = ForgottenState::parse_bytes(&raw);
    assert_eq!(st.here, 1_750_000_100);
    assert_eq!(st.devices.len(), 2);
    assert_eq!(st.devices.get("phone"), Some(&1_750_000_050));
    assert_eq!(st.devices.get("tablet"), Some(&1_750_000_200));

    let tmp = TempDir::new("forgotten-wal");
    let forg_path = tmp.path.join("test.forgotten");
    st.save(&forg_path).unwrap();
    let loaded = ForgottenState::load(&forg_path).unwrap().unwrap();
    assert_eq!(loaded, st);

    st.here = 1_750_000_000 + MAX_FUTURE_SKEW_SECS + 10;
    st.sanitize(1_750_000_000);
    assert_eq!(st.here, 0);
    assert_eq!(st.devices.len(), 2);

    // WAL append truncates a crashed partial line before writing the next record.
    let wal_path = tmp.path.join("sub/test.wal");
    fs::create_dir_all(wal_path.parent().unwrap()).unwrap();
    fs::write(&wal_path, b"good1\tval1\t1\t1750000000\t0\npartial_corrupt").unwrap();
    append_wal_line(&wal_path, "good2\tval2\t2\t1750000001\t0").unwrap();
    let wal_text = fs::read_to_string(&wal_path).unwrap();
    assert_eq!(
        wal_text,
        "good1\tval1\t1\t1750000000\t0\ngood2\tval2\t2\t1750000001\t0\n"
    );
}

// --- opencc::ConvTable tests ---

fn build_conv_section(
    s2t_chars: &[(char, char)],
    t2s_chars: &[(char, char)],
    s2t_phrases: &[(&str, &str)],
    t2s_phrases: &[(&str, &str)],
) -> Vec<u8> {
    let mut s2t_c: Vec<(u32, u32)> = s2t_chars
        .iter()
        .map(|&(a, b)| (a as u32, b as u32))
        .collect();
    s2t_c.sort_unstable();
    let mut t2s_c: Vec<(u32, u32)> = t2s_chars
        .iter()
        .map(|&(a, b)| (a as u32, b as u32))
        .collect();
    t2s_c.sort_unstable();

    let mut s2t_p: Vec<(&str, &str)> = s2t_phrases.to_vec();
    s2t_p.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut t2s_p: Vec<(&str, &str)> = t2s_phrases.to_vec();
    t2s_p.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    let mut pool = Vec::new();
    let mut intern = |s: &str| -> (u32, u16) {
        let off = pool.len() as u32;
        pool.extend_from_slice(s.as_bytes());
        (off, s.len() as u16)
    };

    let mut s2t_p_recs = Vec::new();
    let mut s2t_max = 0u32;
    for (k, v) in s2t_p {
        let (ko, kl) = intern(k);
        let (vo, vl) = intern(v);
        s2t_max = s2t_max.max(kl as u32);
        s2t_p_recs.push((ko, vo, kl, vl));
    }
    let mut t2s_p_recs = Vec::new();
    let mut t2s_max = 0u32;
    for (k, v) in t2s_p {
        let (ko, kl) = intern(k);
        let (vo, vl) = intern(v);
        t2s_max = t2s_max.max(kl as u32);
        t2s_p_recs.push((ko, vo, kl, vl));
    }

    let mut out = Vec::new();
    for v in [
        s2t_c.len() as u32,
        s2t_p_recs.len() as u32,
        t2s_c.len() as u32,
        t2s_p_recs.len() as u32,
        s2t_max,
        t2s_max,
        pool.len() as u32,
        0u32, // reserved header padding (32 bytes total)
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    assert_eq!(out.len(), CONV_HEADER_SIZE);
    for (s, d) in s2t_c {
        out.extend_from_slice(&s.to_le_bytes());
        out.extend_from_slice(&d.to_le_bytes());
    }
    for (s, d) in t2s_c {
        out.extend_from_slice(&s.to_le_bytes());
        out.extend_from_slice(&d.to_le_bytes());
    }
    for (ko, vo, kl, vl) in s2t_p_recs {
        out.extend_from_slice(&ko.to_le_bytes());
        out.extend_from_slice(&vo.to_le_bytes());
        out.extend_from_slice(&kl.to_le_bytes());
        out.extend_from_slice(&vl.to_le_bytes());
    }
    for (ko, vo, kl, vl) in t2s_p_recs {
        out.extend_from_slice(&ko.to_le_bytes());
        out.extend_from_slice(&vo.to_le_bytes());
        out.extend_from_slice(&kl.to_le_bytes());
        out.extend_from_slice(&vl.to_le_bytes());
    }
    out.extend_from_slice(&pool);
    out
}

#[test]
fn opencc_conv_table_s2t_t2s_longest_match_and_bounds() {
    let sec = build_conv_section(
        &[('发', '發'), ('头', '頭'), ('国', '國')],
        &[('發', '发'), ('髮', '发'), ('頭', '头'), ('國', '国')],
        &[("头发", "頭髮"), ("头发丝", "頭髮絲")],
        &[("頭髮", "头发"), ("頭髮絲", "头发丝")],
    );

    // Embed at a non-zero offset inside a larger buffer.
    let mut buf = vec![0xAAu8; 16];
    buf.extend_from_slice(&sec);
    buf.extend_from_slice(&[0xBBu8; 8]);

    let table = ConvTable::parse(&buf, 16, sec.len()).expect("valid CONV section");
    assert!(!table.is_empty());

    // Longest phrase beats shorter phrase and char fallback.
    assert_eq!(table.to_traditional(&buf, "头发丝"), "頭髮絲");
    assert_eq!(table.to_traditional(&buf, "头发"), "頭髮");
    assert_eq!(table.to_traditional(&buf, "发国"), "發國");
    assert_eq!(table.to_traditional(&buf, "ABC头发123!"), "ABC頭髮123!");
    assert_eq!(table.to_traditional(&buf, ""), "");

    // Reverse T->S conversion.
    assert_eq!(table.to_simplified(&buf, "頭髮絲"), "头发丝");
    assert_eq!(table.to_simplified(&buf, "發國"), "发国");

    // Truncated / out-of-bounds sections are rejected cleanly.
    assert!(ConvTable::parse(&buf, 16, CONV_HEADER_SIZE - 1).is_none());
    assert!(ConvTable::parse(&buf, 16, sec.len() - 1).is_none());
    assert!(ConvTable::parse(&buf, 16, buf.len()).is_none());
}
