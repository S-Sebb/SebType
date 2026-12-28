//! Tests for legacy Rime `custom_phrase.txt`, `*.userdb.txt` snapshots, multi-device sync,
//! deletion tombstone resolution, fail-closed corrupt SSTable handling, legacy menu/page_size
//! migration, and uncompressed LevelDB SSTable + WAL parsing (portable across Linux and Windows).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use sebtype_pinyin::UserStore;
use sebtype_win_server::rime_migrate::{migrate_from_rime, LEVELDB_TABLE_MAGIC};

fn put_varint32(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push(((v & 0x7f) as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_varint64(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(((v & 0x7f) as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_u32_le(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64_le(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn make_block(entries: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut block = Vec::new();
    let mut prev: Vec<u8> = Vec::new();
    for (k, v) in entries {
        let mut shared = 0usize;
        while shared < prev.len() && shared < k.len() && prev[shared] == k[shared] {
            shared += 1;
        }
        let non_shared = k.len() - shared;
        put_varint32(&mut block, shared as u32);
        put_varint32(&mut block, non_shared as u32);
        put_varint32(&mut block, v.len() as u32);
        block.extend_from_slice(&k[shared..]);
        block.extend_from_slice(v);
        prev = k.clone();
    }
    put_u32_le(&mut block, 0); // 1 restart at offset 0
    put_u32_le(&mut block, 1); // num_restarts = 1
    block
}

fn make_internal_key(user_key: &[u8], seq: u64, kind: u8) -> Vec<u8> {
    let mut ik = user_key.to_vec();
    put_u64_le(&mut ik, (seq << 8) | (kind as u64));
    ik
}

fn build_sst(entries: &[(Vec<u8>, Vec<u8>)], compression: u8) -> Vec<u8> {
    let mut sst = Vec::new();
    let data_block = make_block(entries);
    let data_off = 0u64;
    let data_sz = data_block.len() as u64;
    sst.extend_from_slice(&data_block);
    sst.push(compression);
    put_u32_le(&mut sst, 0);

    let meta_off = sst.len() as u64;
    let meta_block = make_block(&[]);
    let meta_sz = meta_block.len() as u64;
    sst.extend_from_slice(&meta_block);
    sst.push(0);
    put_u32_le(&mut sst, 0);

    let mut data_handle = Vec::new();
    put_varint64(&mut data_handle, data_off);
    put_varint64(&mut data_handle, data_sz);
    let index_block = make_block(&[(b"z".to_vec(), data_handle)]);
    let idx_off = sst.len() as u64;
    let idx_sz = index_block.len() as u64;
    sst.extend_from_slice(&index_block);
    sst.push(0);
    put_u32_le(&mut sst, 0);

    let mut footer = Vec::new();
    put_varint64(&mut footer, meta_off);
    put_varint64(&mut footer, meta_sz);
    put_varint64(&mut footer, idx_off);
    put_varint64(&mut footer, idx_sz);
    footer.resize(40, 0);
    put_u64_le(&mut footer, LEVELDB_TABLE_MAGIC);
    sst.extend_from_slice(&footer);
    sst
}

fn build_wal_full_record(seq: u64, ops: &[(u8, &[u8], &[u8])]) -> Vec<u8> {
    let mut batch = Vec::new();
    put_u64_le(&mut batch, seq);
    put_u32_le(&mut batch, ops.len() as u32);
    for &(tag, k, v) in ops {
        batch.push(tag);
        put_varint32(&mut batch, k.len() as u32);
        batch.extend_from_slice(k);
        if tag == 1 {
            put_varint32(&mut batch, v.len() as u32);
            batch.extend_from_slice(v);
        }
    }
    let mut wal = Vec::new();
    put_u32_le(&mut wal, 0); // crc placeholder
    wal.push((batch.len() & 0xff) as u8);
    wal.push(((batch.len() >> 8) & 0xff) as u8);
    wal.push(1); // FULL
    wal.extend_from_slice(&batch);
    wal
}

fn write_bytes(p: &Path, content: &[u8]) {
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, content).unwrap();
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sebtype-rime-migrate-{}-{}-{}",
            tag,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn full_migration_and_idempotency() {
    let tmp = TempDir::new("full");
    let rime = tmp.path.join("Rime");
    let dest = tmp.path.join("chinese");

    write_bytes(
        &rime.join("installation.yaml"),
        b"distribution_code_name: Weasel\ninstallation_id: \"pc-win-1\"\n",
    );

    write_bytes(
        &rime.join("custom_phrase.txt"),
        concat!(
            "# Rime table\n",
            "# https://github.com/iDvel/rime-ice\n",
            "又双叒叕\tyoushuan\t1\n",
            "# SebType: My words\n",
            "赛博打字\tsaibodazi\t500\n",
            "测试词\tceshici\n"
        )
        .as_bytes(),
    );

    let sst = build_sst(
        &[
            (make_internal_key(b"\x01/tick", 1, 1), b"42".to_vec()),
            (
                make_internal_key("bei jing \t北京".as_bytes(), 2, 1),
                b"c=5 d=1.0 t=40".to_vec(),
            ),
            (
                make_internal_key("shan chu \t删除".as_bytes(), 3, 1),
                b"c=2 d=1.0 t=35".to_vec(),
            ),
        ],
        0,
    );
    write_bytes(&rime.join("rime_ice.userdb").join("000005.ldb"), &sst);

    let wal = build_wal_full_record(
        10,
        &[
            (0, "shan chu \t删除".as_bytes(), b""),
            (1, "wo men \t我们".as_bytes(), b"c=7 d=1.5 t=45"),
        ],
    );
    write_bytes(&rime.join("rime_ice.userdb").join("000006.log"), &wal);

    write_bytes(
        &rime
            .join("sync")
            .join("pc-win-1")
            .join("rime_ice.userdb.txt"),
        "# Rime user dictionary\n#@/db_name\trime_ice\nni hao \t你好\tc=3 d=1 t=30\n".as_bytes(),
    );
    write_bytes(
        &rime
            .join("sync")
            .join("pc-win-1")
            .join("zh_my_words.userdb.txt"),
        b"# SebType Chinese My words\nignored\tentry\t1\n",
    );
    write_bytes(
        &rime
            .join("sync")
            .join("phone-1")
            .join("rime_ice.userdb.txt"),
        "# Rime user dictionary\n#@/db_name\trime_ice\nshou ji \t手机\tc=4 d=1 t=50\n".as_bytes(),
    );

    write_bytes(
        &dest.join("zh_learned.tsv"),
        "# SebType zh_learned 1\nni hao\t你好\t99\t1765000000\t0\n".as_bytes(),
    );

    let r1 = migrate_from_rime(&rime, &dest, None, 1_765_001_000);
    assert!(r1.ran && r1.ok);
    assert_eq!(r1.my_words_count, 2);
    assert_eq!(r1.learned_count, 2); // 北京 and 我们 (删除 deleted in WAL, 你好 already existed)
    assert_eq!(r1.synced_devices_count, 1);

    let my_words = fs::read_to_string(dest.join("zh_my_words.tsv")).unwrap();
    assert!(!my_words.contains("又双叒叕"));
    assert!(my_words.contains("赛博打字\tsaibodazi\t500\n"));
    assert!(my_words.contains("测试词\tceshici\n"));

    let learned = fs::read_to_string(dest.join("zh_learned.tsv")).unwrap();
    assert!(learned.contains("bei jing\t北京\t5\t1577836840\t0\n"));
    assert!(learned.contains("wo men\t我们\t7\t1577836845\t0\n"));
    assert!(learned.contains("ni hao\t你好\t99\t1765000000\t0\n"));
    assert!(!learned.contains("删除"));
    assert!(!learned.contains("tick"));
    assert!(!learned.contains("ignored"));

    let phone_sync = fs::read_to_string(
        dest.join("sync")
            .join("phone-1")
            .join("rime_ice.userdb.txt"),
    )
    .unwrap();
    assert!(phone_sync.contains("手机"));
    assert!(dest.join("zh_migrated.stamp").exists());

    // Idempotent second call
    let r2 = migrate_from_rime(&rime, &dest, None, 1_765_002_000);
    assert!(!r2.ran && r2.ok);
}

#[test]
fn standard_rime_table_custom_phrase_without_marker() {
    let tmp = TempDir::new("standard-table");
    let rime = tmp.path.join("Rime");
    let dest = tmp.path.join("chinese");
    write_bytes(
        &rime.join("custom_phrase.txt"),
        "# Rime table\n# coding: utf-8\n赛博打字\tsaibodazi\t10\n".as_bytes(),
    );
    let r = migrate_from_rime(&rime, &dest, None, 1_765_001_000);
    assert!(r.ran && r.ok);
    assert_eq!(r.my_words_count, 1);
    let my_words = fs::read_to_string(dest.join("zh_my_words.tsv")).unwrap();
    assert!(my_words.contains("赛博打字\tsaibodazi\t10\n"));
}

#[test]
fn stock_rime_ice_only_custom_phrase_skipped() {
    let tmp = TempDir::new("stock");
    let rime = tmp.path.join("Rime");
    let dest = tmp.path.join("chinese");
    write_bytes(
        &rime.join("custom_phrase.txt"),
        "# Rime table\n# rime-ice\n又双叒叕\tyoushuan\t1\n".as_bytes(),
    );
    let r = migrate_from_rime(&rime, &dest, None, 1_765_001_000);
    assert!(r.ran && r.ok);
    assert_eq!(r.my_words_count, 0);
    assert!(!dest.join("zh_my_words.tsv").exists());
    assert!(dest.join("zh_migrated.stamp").exists());
}

#[test]
fn local_tombstone_suppresses_older_remote_entry_in_user_store() {
    let tmp = TempDir::new("tombstone-remote");
    let rime = tmp.path.join("Rime");
    let dest = tmp.path.join("chinese");
    write_bytes(
        &rime.join("installation.yaml"),
        b"installation_id: \"pc-1\"\n",
    );

    write_bytes(
        &rime.join("rime_ice.userdb.txt"),
        "# Rime user dictionary\nlao ci \t老词\tc=9 d=1 t=50\nxin ci \t新词\tc=-2 d=1 t=100\n"
            .as_bytes(),
    );
    write_bytes(
        &rime.join("sync").join("pc-1").join("rime_ice.userdb.txt"),
        "# Rime user dictionary\nlao ci \t老词\tc=-9 d=1 t=100\n".as_bytes(),
    );
    write_bytes(
        &rime
            .join("sync")
            .join("phone-1")
            .join("rime_ice.userdb.txt"),
        "# Rime user dictionary\nlao ci \t老词\tc=5 d=1 t=90\nxin ci \t新词\tc=4 d=1 t=110\n"
            .as_bytes(),
    );

    let r = migrate_from_rime(&rime, &dest, None, 1_765_001_000);
    assert!(r.ran && r.ok);
    assert_eq!(r.tombstone_count, 2);
    assert_eq!(r.synced_devices_count, 1);

    let learned = fs::read_to_string(dest.join("zh_learned.tsv")).unwrap();
    assert!(learned.contains("lao ci\t老词\t0\t1577836900\t1\n"));

    // Verify through real sebtype_pinyin::UserStore!
    let mut store = UserStore::new();
    store.init(
        dest.to_string_lossy().into_owned(),
        None,
        Some(Arc::new(|| 1_765_001_000)),
    );
    assert!(store.lookup_exact("lao ci").is_empty());
    let revived = store.lookup_exact("xin ci");
    assert_eq!(revived.len(), 1);
    assert_eq!(revived[0].text, "新词");
}

#[test]
fn malformed_sst_fails_closed_without_stamp() {
    {
        let tmp = TempDir::new("corrupt-magic");
        let rime = tmp.path.join("Rime");
        let dest = tmp.path.join("chinese");
        write_bytes(
            &rime.join("rime_ice.userdb").join("000005.ldb"),
            b"not a valid leveldb sstable at all",
        );
        let r = migrate_from_rime(&rime, &dest, None, 1_765_001_000);
        assert!(r.ran && !r.ok);
        assert!(!dest.join("zh_migrated.stamp").exists());
    }
    {
        let tmp = TempDir::new("compressed-sst");
        let rime = tmp.path.join("Rime");
        let dest = tmp.path.join("chinese");
        let compressed = build_sst(
            &[(
                make_internal_key("ni hao \t你好".as_bytes(), 1, 1),
                b"c=3 d=1 t=10".to_vec(),
            )],
            1,
        );
        write_bytes(
            &rime.join("rime_ice.userdb").join("000005.ldb"),
            &compressed,
        );
        let r = migrate_from_rime(&rime, &dest, None, 1_765_001_000);
        assert!(r.ran && !r.ok);
        assert!(!dest.join("zh_migrated.stamp").exists());
    }
}

#[test]
fn page_size_migration() {
    // 1. Existing [Candidates] section without clobbering other keys
    {
        let tmp = TempDir::new("pagesize-existing");
        let rime = tmp.path.join("Rime");
        let dest = tmp.path.join("chinese");
        let conf = tmp.path.join("sebtype.conf");
        write_bytes(
            &rime.join("rime_ice.custom.yaml"),
            "patch:\n  schema/name: 中文\n  menu/page_size: 8  # custom\n".as_bytes(),
        );
        write_bytes(
            &conf,
            b"[Candidates]\nVertical=1\nFontSize=14\n[Learning]\nOn=true\n",
        );
        let r = migrate_from_rime(&rime, &dest, Some(&conf), 1_765_001_000);
        assert!(r.ran && r.ok);
        assert_eq!(r.migrated_page_size, 8);
        let text = fs::read_to_string(&conf).unwrap();
        assert!(text
            .contains("[Candidates]\nVertical=1\nFontSize=14\nPageSize=8\n[Learning]\nOn=true\n"));
    }
    // 2. Does NOT overwrite an explicit PageSize already present
    {
        let tmp = TempDir::new("pagesize-preserve");
        let rime = tmp.path.join("Rime");
        let dest = tmp.path.join("chinese");
        let conf = tmp.path.join("sebtype.conf");
        write_bytes(
            &rime.join("rime_ice.custom.yaml"),
            b"patch:\n  menu/page_size: 9\n",
        );
        write_bytes(&conf, b"[Candidates]\nPageSize=5\n");
        let r = migrate_from_rime(&rime, &dest, Some(&conf), 1_765_001_000);
        assert!(r.ran && r.ok);
        assert_eq!(r.migrated_page_size, 0);
        assert_eq!(
            fs::read_to_string(&conf).unwrap(),
            "[Candidates]\nPageSize=5\n"
        );
    }
    // 3. Creates [Candidates] section when sebtype.conf does not exist yet
    {
        let tmp = TempDir::new("pagesize-new");
        let rime = tmp.path.join("Rime");
        let dest = tmp.path.join("chinese");
        let conf = tmp.path.join("sebtype.conf");
        write_bytes(
            &rime.join("rime_ice.custom.yaml"),
            b"patch:\n  menu/page_size: 7\n",
        );
        let r = migrate_from_rime(&rime, &dest, Some(&conf), 1_765_001_000);
        assert!(r.ran && r.ok);
        assert_eq!(r.migrated_page_size, 7);
        assert_eq!(
            fs::read_to_string(&conf).unwrap(),
            "[Candidates]\nPageSize=7\n"
        );
    }
}

#[test]
fn missing_rime_dir_marks_migrated() {
    let tmp = TempDir::new("missing");
    let r = migrate_from_rime(
        &tmp.path.join("NoSuchRime"),
        &tmp.path.join("chinese"),
        None,
        1_765_001_000,
    );
    assert!(r.ran && r.ok);
    assert_eq!(r.learned_count, 0);
    assert_eq!(r.my_words_count, 0);
    assert!(tmp.path.join("chinese").join("zh_migrated.stamp").exists());
}

#[test]
fn rust_migrated_marker_skips_snappy_leveldb() {
    let tmp = TempDir::new("rust-first");
    let rime = tmp.path.join("Rime");
    let dest = tmp.path.join("chinese");
    let snappy_sst = build_sst(
        &[(
            make_internal_key("ni hao \t你好".as_bytes(), 1, 1),
            b"c=5 d=1 t=40".to_vec(),
        )],
        1,
    );
    write_bytes(
        &rime.join("rime_ice.userdb").join("000005.ldb"),
        &snappy_sst,
    );
    write_bytes(&dest.join(".rime-migrated"), b"1\n");

    let r = migrate_from_rime(&rime, &dest, None, 1_765_001_000);
    assert!(!r.ran && r.ok);
    assert!(!dest.join("zh_learned.tsv").exists());
}

#[test]
fn failed_leveldb_defers_writes_until_clean_retry_and_preserves_raw_peer_sync_bytes() {
    let tmp = TempDir::new("fail-closed-retry");
    let rime = tmp.path.join("Rime");
    let dest = tmp.path.join("chinese");

    write_bytes(
        &rime.join("installation.yaml"),
        b"installation_id: \"pc-1\"\n",
    );
    // Older snapshot still has live "ni hao / 你好" at tick 20.
    write_bytes(
        &rime.join("rime_ice.userdb.txt"),
        "# Rime user dictionary\nni hao \t你好\tc=5 d=1 t=20\n".as_bytes(),
    );
    // Peer sync snapshot containing a raw non-UTF-8 byte (0xFF) in a comment line.
    let raw_peer: Vec<u8> = b"# Rime user dictionary\n# raw-\xff-marker\nshou ji \t\xe6\x89\x8b\xe6\x9c\xba\tc=4 d=1 t=50\n".to_vec();
    write_bytes(
        &rime
            .join("sync")
            .join("phone-raw")
            .join("rime_ice.userdb.txt"),
        &raw_peer,
    );
    // Corrupt LevelDB file causes first attempt to fail closed.
    write_bytes(
        &rime.join("rime_ice.userdb").join("000005.ldb"),
        b"corrupt leveldb",
    );

    let r1 = migrate_from_rime(&rime, &dest, None, 1_765_001_000);
    assert!(r1.ran && !r1.ok);
    assert!(!dest.join("zh_migrated.stamp").exists());
    // Must NOT persist stale snapshot entries or peer sync files when source collection failed.
    assert!(!dest.join("zh_learned.tsv").exists());
    assert!(!dest
        .join("sync")
        .join("phone-raw")
        .join("rime_ice.userdb.txt")
        .exists());

    // Now fix the LevelDB file with a newer deletion tombstone for "ni hao / 你好" (t=50)
    // and a new live word "wo men / 我们" (t=60).
    let fixed_sst = build_sst(
        &[
            (
                make_internal_key("ni hao \t你好".as_bytes(), 1, 1),
                b"c=-5 d=1 t=50".to_vec(),
            ),
            (
                make_internal_key("wo men \t我们".as_bytes(), 2, 1),
                b"c=3 d=1 t=60".to_vec(),
            ),
        ],
        0,
    );
    write_bytes(&rime.join("rime_ice.userdb").join("000005.ldb"), &fixed_sst);

    let r2 = migrate_from_rime(&rime, &dest, None, 1_765_002_000);
    assert!(r2.ran && r2.ok);
    assert_eq!(r2.tombstone_count, 1);
    assert_eq!(r2.learned_count, 1);
    assert_eq!(r2.synced_devices_count, 1);
    assert!(dest.join("zh_migrated.stamp").exists());

    let learned = fs::read_to_string(dest.join("zh_learned.tsv")).unwrap();
    // Newer deletion at t=50 wins over older snapshot live entry at t=20!
    assert!(learned.contains("ni hao\t你好\t0\t1577836850\t1\n"));
    assert!(learned.contains("wo men\t我们\t3\t1577836860\t0\n"));

    // Peer sync file is preserved byte-for-byte unchanged (including raw 0xFF byte).
    let copied_peer = fs::read(
        dest.join("sync")
            .join("phone-raw")
            .join("rime_ice.userdb.txt"),
    )
    .unwrap();
    assert_eq!(copied_peer, raw_peer);
}

#[test]
fn tab_and_cr_delimited_rime_metadata_tokens_parse() {
    let tmp = TempDir::new("tab-meta");
    let rime = tmp.path.join("Rime");
    let dest = tmp.path.join("chinese");

    write_bytes(
        &rime.join("rime_ice.userdb.txt"),
        "# Rime user dictionary\nni hao \t你好\tc=6\td=1.0\tt=42\nwo men \t我们\tc=3\rd=1.0\rt=55\r\n"
            .as_bytes(),
    );

    let r = migrate_from_rime(&rime, &dest, None, 1_765_001_000);
    assert!(r.ran && r.ok);
    assert_eq!(r.learned_count, 2);

    let learned = fs::read_to_string(dest.join("zh_learned.tsv")).unwrap();
    assert!(learned.contains("ni hao\t你好\t6\t1577836842\t0\n"));
    assert!(learned.contains("wo men\t我们\t3\t1577836855\t0\n"));
}
