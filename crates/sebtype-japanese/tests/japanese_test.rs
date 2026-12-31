// Comprehensive unit and hardening tests for `sebtype-japanese`.
// Apache-2.0, SebType.

mod common;

use std::fs;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use sebtype_core::{modifier, Core, Engine, Field, Key, Lang, Settings};
use sebtype_japanese::{
    append_utf8, is_katakana_text, make_japanese, next_codepoint, utf8_char_count, BunsetsuSegment,
    JaDict, JaLattice, JaStore, JapaneseEngine, JapaneseModel, JapanesePaths, LearnUndoRecord,
    PrevContext, RomajiBuffer, RomajiTable, TransitionUndoRecord, POS_NOUN, POS_PROPER_NOUN,
    POS_SUPPRESSION_WORD,
};

use common::{
    build_standard_fixture, pb_bytes_field, pb_varint_field, repo_ja_dict, type_ascii,
    MiniJaDictBuilder, TempDir, K_BACK_SPACE, K_DELETE, K_DOWN, K_ESCAPE, K_F10, K_F2, K_F6, K_F7,
    K_F8, K_F9, K_HOME, K_LEFT, K_PAGE_DOWN, K_RETURN, K_RIGHT, K_SPACE, K_TAB, K_UP,
};

// --- 0. Compile-time Send assertions ---

#[test]
fn types_are_send() {
    fn assert_send<T: Send>() {}
    assert_send::<JaDict>();
    assert_send::<JaStore>();
    assert_send::<JaLattice>();
    assert_send::<RomajiTable>();
    assert_send::<RomajiBuffer>();
    assert_send::<JapaneseEngine>();
    assert_send::<JapaneseModel>();
}

// --- 1. JaDict Binary Format & Bounds Checks ---

#[test]
fn ja_dict_loads_valid_fixture_and_verifies_all_sections() {
    let bytes = build_standard_fixture();
    let mut dict = JaDict::new();
    assert!(dict.open_buffer(bytes));
    assert!(dict.valid());
    assert!(dict.verify_checksum());
    assert_eq!(dict.pos_count(), 6);
    assert_eq!(dict.conn_cost(1, 2), 128);
    assert_eq!(dict.conn_cost(1, 3), 192);
    assert_eq!(dict.conn_cost(3, 3), 2048); // row mode
    assert_eq!(dict.prefix_penalty(2), 3000);
    assert!(!dict.is_bunsetsu_boundary(1, 2));
    assert!(dict.is_bunsetsu_boundary(2, 1));
    assert_eq!(dict.bigram_delta(20, 22), -1200);
    assert_eq!(dict.bigram_delta(20, 23), 0);
    assert_eq!(dict.lookup_single_kanji("あ"), "亜阿愛");
    assert_eq!(dict.lookup_variant_desc("阿"), "唖の異体字");
    let syms = dict.lookup_symbols("かっこ");
    assert_eq!(syms.len(), 1);
    assert_eq!(syms[0].value, "「」");
    assert_eq!(syms[0].cursor_offset, -1);
    let rcors = dict.lookup_reading_corrections("ふいんき");
    assert_eq!(rcors.len(), 1);
    assert_eq!(rcors[0].word, "雰囲気");
    dict.warm();
}

#[test]
fn ja_dict_rejects_corrupted_and_truncated_buffers() {
    let bytes = build_standard_fixture();
    let mut dict = JaDict::new();

    let mut bad_magic = bytes.clone();
    bad_magic[0] = b'X';
    assert!(!dict.open_buffer(bad_magic));

    let mut bad_ver = bytes.clone();
    bad_ver[4] = 99;
    assert!(!dict.open_buffer(bad_ver));

    let mut bad_crc = bytes.clone();
    *bad_crc.last_mut().unwrap() ^= 0xFF;
    assert!(!dict.open_buffer(bad_crc));

    let mut trunc = bytes.clone();
    trunc.truncate(bytes.len() / 2);
    assert!(!dict.open_buffer(trunc));
}

#[test]
fn ja_dict_opens_subrange_with_non_zero_offset() {
    let tmp = TempDir::new("mmap_off");
    let dict_bytes = build_standard_fixture();
    let apk = tmp.path.join("fake.apk");
    let mut blob = vec![b'Z'; 4112];
    blob.extend_from_slice(&dict_bytes);
    blob.extend_from_slice(&[b'Y'; 128]);
    fs::write(&apk, &blob).unwrap();

    let mut dict = JaDict::new();
    assert!(dict.open_file(&apk, 4112, dict_bytes.len() as i64));
    assert!(dict.valid());
    assert!(dict.is_mmapped());
    assert_eq!(dict.conn_cost(1, 2), 128);
}

#[test]
fn ja_dict_opens_unaligned_offset_and_apk_4100_subrange_zero_copy() {
    let tmp = TempDir::new("mmap_apk4100");
    let dict_bytes = build_standard_fixture();

    // 4-byte-aligned APK subfile offset 4100 (4096 + 4, not 8-byte aligned!)
    let apk_4100 = tmp.path.join("apk_4100.apk");
    let mut blob = vec![b'P'; 4100];
    blob.extend_from_slice(&dict_bytes);
    blob.extend_from_slice(&[b'Q'; 64]);
    fs::write(&apk_4100, &blob).unwrap();

    let mut d4100 = JaDict::new();
    assert!(d4100.open_file(&apk_4100, 4100, dict_bytes.len() as i64));
    assert!(d4100.valid());
    assert!(
        d4100.is_mmapped(),
        "offset 4100 must map zero-copy without heap copy"
    );
    assert_eq!(d4100.conn_cost(1, 2), 128);
    assert_eq!(d4100.conn_cost(3, 3), 2048);

    // Offset 4 (matching OpensUnalignedOffsetSubrangeSafely)
    let apk_4 = tmp.path.join("unaligned.apk");
    let mut blob4 = vec![b'X'; 4];
    blob4.extend_from_slice(&dict_bytes);
    fs::write(&apk_4, &blob4).unwrap();
    let mut d4 = JaDict::new();
    assert!(d4.open_file(&apk_4, 4, dict_bytes.len() as i64));
    assert!(d4.valid());
    assert_eq!(d4.conn_cost(1, 2), 128);
    assert_eq!(d4.conn_cost(3, 3), 2048);

    // Odd offset 3 also works safely via unaligned byte loads
    let apk_3 = tmp.path.join("odd3.apk");
    let mut blob3 = vec![b'X'; 3];
    blob3.extend_from_slice(&dict_bytes);
    fs::write(&apk_3, &blob3).unwrap();
    let mut d3 = JaDict::new();
    assert!(d3.open_file(&apk_3, 3, dict_bytes.len() as i64));
    assert!(d3.valid());
    assert_eq!(d3.conn_cost(1, 2), 128);
}

// --- 2. Romaji FSM Edge Cases ---

#[test]
fn ja_romaji_handles_n_disambiguation_sokuon_and_small_kana() {
    let mut tbl = RomajiTable::new();
    tbl.load_builtin(false);
    let mut buf = RomajiBuffer::new();
    buf.init(Arc::new(tbl), false);

    let mut run = |keys: &str| {
        buf.clear();
        for b in keys.bytes() {
            buf.insert_char(b as u32, false);
        }
        buf.finalize_pending();
        buf.reading(true)
    };

    assert_eq!(run("kin'en"), "きんえん");
    assert_eq!(run("kinnen"), "きんえん");
    assert_eq!(run("kinen"), "きねん");
    assert_eq!(run("kanji"), "かんじ");
    assert_eq!(run("nihon"), "にほん");
    assert_eq!(run("nyan"), "にゃん");

    assert_eq!(run("kitte"), "きって");
    assert_eq!(run("matcha"), "まっちゃ");
    assert_eq!(run("ww"), "ww");
    assert_eq!(run("www"), "www");
    assert_eq!(run("wwww"), "wwww");
    assert_eq!(run("wwwww"), "wwwww");
    assert_eq!(run("www."), "www。");
    assert_eq!(run("wwa"), "っわ");

    assert_eq!(run("si"), "し");
    assert_eq!(run("shi"), "し");
    assert_eq!(run("ti"), "ち");
    assert_eq!(run("chi"), "ち");
    assert_eq!(run("tu"), "つ");
    assert_eq!(run("tsu"), "つ");
    assert_eq!(run("la"), "ぁ");
    assert_eq!(run("xa"), "ぁ");
    assert_eq!(run("ltsu"), "っ");
    assert_eq!(run("xtu"), "っ");
    assert_eq!(run("xka"), "ヵ");
    assert_eq!(run("lke"), "ヶ");
    assert_eq!(run("va"), "ゔぁ");
    assert_eq!(run("thi"), "てぃ");
    assert_eq!(run("z/"), "・");
    assert_eq!(run("z-"), "〜");
    assert_eq!(run("[a]"), "「あ」");
}

#[test]
fn ja_romaji_character_level_backspace_and_latin_run() {
    let mut tbl = RomajiTable::new();
    tbl.load_builtin(false);
    let mut buf = RomajiBuffer::new();
    buf.init(Arc::new(tbl), false);

    for b in "kyash".bytes() {
        buf.insert_char(b as u32, false);
    }
    assert_eq!(buf.pending(), "sh");
    assert!(buf.backspace());
    assert_eq!(buf.pending(), "s");
    assert!(buf.backspace());
    assert!(buf.pending().is_empty());
    assert_eq!(buf.reading(false), "きゃ");
    assert!(buf.backspace());
    assert_eq!(buf.reading(false), "き");
    assert!(buf.backspace());
    assert!(buf.empty());

    buf.clear();
    buf.insert_char(b'G' as u32, true);
    for b in "oogle".bytes() {
        buf.insert_char(b as u32, false);
    }
    assert!(buf.in_latin_run());
    assert_eq!(buf.display_text().0, "Google");
}

#[test]
fn ja_romaji_mode_transforms_and_case_cycle() {
    assert_eq!(RomajiBuffer::to_hiragana("カタカナ"), "かたかな");
    assert_eq!(RomajiBuffer::to_full_katakana("にほんご"), "ニホンゴ");
    assert_eq!(RomajiBuffer::to_half_width("がぎぐ", "gagigu"), "ｶﾞｷﾞｸﾞ");
    assert_eq!(RomajiBuffer::to_full_alnum("nihongo", 0), "ｎｉｈｏｎｇｏ");
    assert_eq!(RomajiBuffer::to_full_alnum("nihongo", 1), "ＮＩＨＯＮＧＯ");
    assert_eq!(RomajiBuffer::to_full_alnum("nihongo", 2), "Ｎｉｈｏｎｇｏ");
    assert_eq!(RomajiBuffer::to_half_alnum("nihongo", 0), "nihongo");
    assert_eq!(RomajiBuffer::to_half_alnum("nihongo", 1), "NIHONGO");
    assert_eq!(RomajiBuffer::to_half_alnum("nihongo", 2), "Nihongo");
}

// --- 3. JaLattice Conversion, Bunsetsu, Resize, Prediction & Typo Recovery ---

#[test]
fn ja_lattice_bunsetsu_segmentation_resize_and_prediction() {
    let mut dict = JaDict::new();
    assert!(dict.open_buffer(build_standard_fixture()));
    let mut lat = JaLattice::new();
    lat.init(Some(Arc::new(dict)), false);

    let mut res = lat.convert("わたしはがくせいです", None, true, PrevContext::default());
    assert_eq!(res.segments.len(), 2);
    assert_eq!(res.segments[0].surface, "私は");
    assert_eq!(res.segments[1].surface, "学生です");

    assert!(lat.resize_segment(
        &mut res.segments,
        0,
        -1,
        "わたしはがくせいです",
        None,
        true,
        false
    ));
    assert_eq!(res.segments[0].reading, "わたし");
    assert_eq!(res.segments[0].surface, "私");

    let bres = lat.convert("はしをわたる", None, true, PrevContext::default());
    let joined: String = bres.segments.iter().map(|s| s.surface.as_str()).collect();
    assert_eq!(joined, "橋を渡る");

    let rres = lat.convert("ふいんき", None, true, PrevContext::default());
    assert_eq!(rres.segments.len(), 1);
    assert_eq!(rres.segments[0].surface, "雰囲気");

    let tres = lat.convert("にほごん", None, true, PrevContext::default());
    assert!(!tres.segments.is_empty());
    assert_eq!(tres.segments[0].surface, "日本語");

    let preds = lat.predict(
        "ありがと",
        "arigato",
        None,
        true,
        10,
        false,
        PrevContext::default(),
    );
    assert!(preds.iter().any(|p| p.text == "ありがとう"));
    assert!(preds.iter().any(|p| p.text == "ありがとうございます"));
}

// --- 4. JaStore Learning, Incognito, Forget, CRDT Sync, Importer & Mozc Migration ---

#[test]
fn ja_store_learning_incognito_tombstone_forget_and_sync() {
    let tmp = TempDir::new("store");
    let now = Arc::new(AtomicI64::new(1_750_000_000));
    let clk = {
        let now = Arc::clone(&now);
        Arc::new(move || now.load(Ordering::Relaxed))
    };

    let mut dict = JaDict::new();
    assert!(dict.open_buffer(build_standard_fixture()));

    fs::write(
        tmp.path.join("ja_my_words.tsv"),
        "せぶ\tSebType\t固有名詞\tmy app\nはし\t箸\t抑制単語\n",
    )
    .unwrap();
    fs::create_dir_all(tmp.path.join("ja_learned")).unwrap();
    fs::write(
        tmp.path.join("ja_learned").join("phone.tsv"),
        format!(
            "{}とうきょう\t東京駅\t2\t{}\t0\n",
            JaStore::HEADER,
            now.load(Ordering::Relaxed) - 100
        ),
    )
    .unwrap();

    let mut store = JaStore::new();
    store.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        Some(&dict),
        Some(clk.clone()),
    );

    assert!(store.is_suppressed("はし", "箸"));
    let my_matches = store.lookup_exact("せぶ");
    assert_eq!(my_matches.len(), 1);
    assert_eq!(my_matches[0].surface, "SebType");
    assert!(my_matches[0].my_word);

    let synced_matches = store.lookup_exact("とうきょう");
    assert_eq!(synced_matches.len(), 1);
    assert_eq!(synced_matches[0].surface, "東京駅");

    store.learn("にほんご", "日本語入力", false, None);
    assert!(store.lookup_exact("にほんご").is_empty());

    store.learn("にほんご", "日本語入力", true, None);
    store.learn_transition("私", "学生", true, None);
    store.save();

    let mut reloaded = JaStore::new();
    reloaded.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        Some(&dict),
        Some(clk.clone()),
    );
    let m = reloaded.lookup_exact("にほんご");
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].surface, "日本語入力");
    let nxt = reloaded.lookup_next("私", 5);
    assert_eq!(nxt.len(), 1);
    assert_eq!(nxt[0].surface, "学生");

    now.fetch_add(50, Ordering::Relaxed);
    assert!(reloaded.remove_learned("とうきょう", "東京駅"));
    assert!(reloaded.lookup_exact("とうきょう").is_empty());

    now.fetch_add(50, Ordering::Relaxed);
    reloaded.forget();
    assert!(reloaded.forget_error().is_empty());
    assert!(reloaded.lookup_exact("にほんご").is_empty());
    assert!(reloaded.lookup_next("私", 5).is_empty());

    let mut after_forget = JaStore::new();
    after_forget.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        Some(&dict),
        Some(clk),
    );
    assert!(after_forget.lookup_exact("にほんご").is_empty());
    assert!(after_forget.lookup_exact("とうきょう").is_empty());
    assert_eq!(after_forget.lookup_exact("せぶ").len(), 1);
}

#[test]
fn ja_store_auto_detects_mozc_ms_ime_atok_and_kotoeri_dictionaries() {
    let text = "\u{FEFF}!Microsoft IME Dictionary Tool\r\n!!ATOK_TANGO_TEXT_HEADER_1\r\n# comment\nせぶたいぷ\tSebType\t固有名詞\tIME\nカタカナ\t片仮名\t名詞\n\"ことえり\",\"Kotoeri\",\"普通名詞\"\nだめ\t駄目\t抑制単語\n";
    let words = JaStore::parse_user_dict_text(text);
    assert_eq!(words.len(), 4);
    assert_eq!(words[0].reading, "せぶたいぷ");
    assert_eq!(words[0].surface, "SebType");
    assert_eq!(words[0].pos_type, POS_PROPER_NOUN);
    assert_eq!(words[1].reading, "かたかな");
    assert_eq!(words[1].surface, "片仮名");
    assert_eq!(words[2].reading, "ことえり");
    assert_eq!(words[2].surface, "Kotoeri");
    assert_eq!(words[3].pos_type, POS_SUPPRESSION_WORD);
}

#[test]
fn ja_store_migrates_legacy_mozc_directory_idempotently() {
    let tmp = TempDir::new("migrate");
    let mozc_dir = tmp.path.join("mozc");
    let user_dir = tmp.path.join("ja");
    fs::create_dir_all(mozc_dir.join("mozc_learned")).unwrap();

    let now = 1_750_000_000i64;
    fs::write(
        mozc_dir.join("mozc_learned.txt"),
        format!(
            "# SebType mozc_learned 1\nにほんご\t日本語テスト\t{}\nふるい\t古い記憶\t{}\n",
            now - 50,
            now - 500
        ),
    )
    .unwrap();
    fs::write(
        mozc_dir.join("mozc_learned.forgotten"),
        format!("{}\n", now - 200),
    )
    .unwrap();

    let mut e1 = Vec::new();
    pb_bytes_field(&mut e1, 1, "せぶ".as_bytes());
    pb_bytes_field(&mut e1, 2, "SebType辞書".as_bytes());
    pb_bytes_field(&mut e1, 4, b"comment");
    pb_varint_field(&mut e1, 5, 4);
    let mut d1 = Vec::new();
    pb_bytes_field(&mut d1, 3, b"SebType");
    pb_bytes_field(&mut d1, 4, &e1);

    let mut e2 = Vec::new();
    pb_bytes_field(&mut e2, 1, "ほか".as_bytes());
    pb_bytes_field(&mut e2, 2, "他辞書".as_bytes());
    pb_varint_field(&mut e2, 5, 1);
    let mut d2 = Vec::new();
    pb_bytes_field(&mut d2, 3, b"CustomDict");
    pb_bytes_field(&mut d2, 4, &e2);

    let mut storage = Vec::new();
    pb_bytes_field(&mut storage, 2, &d1);
    pb_bytes_field(&mut storage, 2, &d2);
    fs::write(mozc_dir.join("user_dictionary.db"), &storage).unwrap();

    let mut cfg = Vec::new();
    pb_varint_field(&mut cfg, 47, 2);
    fs::write(mozc_dir.join("config1.db"), &cfg).unwrap();

    let mut dict = JaDict::new();
    assert!(dict.open_buffer(build_standard_fixture()));
    let mut store = JaStore::new();
    store.init(
        user_dir.to_string_lossy().into_owned(),
        mozc_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::new(move || now)),
    );

    assert!(user_dir.join("ja_migrated.stamp").exists());
    assert_eq!(store.migrated_half_width_space(), Some(true));
    assert_eq!(store.lookup_exact("にほんご").len(), 1);
    assert_eq!(store.lookup_exact("にほんご")[0].surface, "日本語テスト");
    assert!(store.lookup_exact("ふるい").is_empty());
    assert_eq!(store.lookup_exact("せぶ").len(), 1);
    assert!(store.lookup_exact("せぶ")[0].my_word);
    assert_eq!(store.lookup_exact("ほか").len(), 1);
    assert!(!store.lookup_exact("ほか")[0].my_word);
}

#[test]
fn ja_store_decodes_utf16_and_shift_jis_user_dictionaries() {
    let u16_str = "!Microsoft IME Dictionary Tool\r\nせぶ\tSebType\t名詞\r\n";
    let mut utf16_le = vec![0xFFu8, 0xFE];
    let mut utf16_be = vec![0xFEu8, 0xFF];
    for u in u16_str.encode_utf16() {
        utf16_le.extend_from_slice(&u.to_le_bytes());
        utf16_be.extend_from_slice(&u.to_be_bytes());
    }
    let w_le = JaStore::parse_user_dict_bytes(&utf16_le);
    assert_eq!(w_le.len(), 1);
    assert_eq!(w_le[0].reading, "せぶ");
    assert_eq!(w_le[0].surface, "SebType");

    let w_be = JaStore::parse_user_dict_bytes(&utf16_be);
    assert_eq!(w_be.len(), 1);
    assert_eq!(w_be[0].reading, "せぶ");
    assert_eq!(w_be[0].surface, "SebType");

    let sjis: &[u8] = b"!!ATOK_TANGO_TEXT_HEADER_1\r\n\x82\xA0\x82\xA2\x82\xA4\t\x83\x65\x83\x58\x83\x67\t\x96\xBC\x8E\x8C\r\n";
    let w_sjis = JaStore::parse_user_dict_bytes(sjis);
    assert_eq!(w_sjis.len(), 1);
    assert_eq!(w_sjis[0].reading, "あいう");
    assert_eq!(w_sjis[0].surface, "テスト");
    assert_eq!(w_sjis[0].pos_type, POS_NOUN);
}

#[test]
fn ja_store_failed_migration_retries_and_half_width_space_persists_across_restart() {
    let tmp = TempDir::new("migrate_retry");
    let mozc_dir = tmp.path.join("mozc");
    let user_dir = tmp.path.join("ja");
    fs::create_dir_all(&mozc_dir).unwrap();
    fs::create_dir_all(&user_dir).unwrap();

    fs::write(user_dir.join("ja_imported"), "obstruction").unwrap();

    let mut e = Vec::new();
    pb_bytes_field(&mut e, 1, "ほか".as_bytes());
    pb_bytes_field(&mut e, 2, "他辞書".as_bytes());
    pb_varint_field(&mut e, 5, 1);
    let mut d = Vec::new();
    pb_bytes_field(&mut d, 3, b"CustomDict");
    pb_bytes_field(&mut d, 4, &e);
    let mut storage = Vec::new();
    pb_bytes_field(&mut storage, 2, &d);
    fs::write(mozc_dir.join("user_dictionary.db"), &storage).unwrap();

    let mut cfg = Vec::new();
    pb_varint_field(&mut cfg, 47, 2);
    fs::write(mozc_dir.join("config1.db"), &cfg).unwrap();

    let mut dict = JaDict::new();
    assert!(dict.open_buffer(build_standard_fixture()));

    let mut first = JaStore::new();
    first.init(
        user_dir.to_string_lossy().into_owned(),
        mozc_dir.to_string_lossy().into_owned(),
        Some(&dict),
        None,
    );
    assert!(!user_dir.join("ja_migrated.stamp").exists());

    fs::remove_file(user_dir.join("ja_imported")).unwrap();
    let mut second = JaStore::new();
    second.init(
        user_dir.to_string_lossy().into_owned(),
        mozc_dir.to_string_lossy().into_owned(),
        Some(&dict),
        None,
    );
    assert!(user_dir.join("ja_migrated.stamp").exists());
    assert_eq!(second.lookup_exact("ほか").len(), 1);
    assert_eq!(second.migrated_half_width_space(), Some(true));

    let mut third = JaStore::new();
    third.init(
        user_dir.to_string_lossy().into_owned(),
        mozc_dir.to_string_lossy().into_owned(),
        Some(&dict),
        None,
    );
    assert_eq!(third.migrated_half_width_space(), Some(true));
}

#[test]
fn ja_store_migration_preserves_remote_device_files_without_inflating_local_learned() {
    let tmp = TempDir::new("migrate_remote");
    let mozc_dir = tmp.path.join("mozc");
    let user_dir = tmp.path.join("ja");
    fs::create_dir_all(mozc_dir.join("mozc_learned")).unwrap();

    let now = 1_750_000_000i64;
    fs::write(
        mozc_dir.join("mozc_learned.forgotten"),
        format!("{}\nphone\t{}\n", now - 100, now - 500),
    )
    .unwrap();
    fs::write(
        mozc_dir.join("mozc_learned.txt"),
        format!(
            "# SebType mozc_learned 1\nにほんご\tローカル新\t{}\n",
            now - 50
        ),
    )
    .unwrap();
    fs::write(
        mozc_dir.join("mozc_learned").join("phone.txt"),
        format!(
            "# SebType mozc_learned 1\nとうきょう\tリモート有効\t{}\nふるい\tリモート古\t{}\n",
            now - 200,
            now - 600
        ),
    )
    .unwrap();

    let mut dict = JaDict::new();
    assert!(dict.open_buffer(build_standard_fixture()));
    let mut store = JaStore::new();
    store.init(
        user_dir.to_string_lossy().into_owned(),
        mozc_dir.to_string_lossy().into_owned(),
        Some(&dict),
        Some(Arc::new(move || now)),
    );

    assert!(user_dir.join("mozc_learned").join("phone.txt").exists());
    let local_content = fs::read_to_string(user_dir.join("ja_learned.tsv")).unwrap();
    assert!(!local_content.contains("リモート有効"));
    assert!(local_content.contains("ローカル新"));

    let mut reloaded = JaStore::new();
    reloaded.init(
        user_dir.to_string_lossy().into_owned(),
        "",
        Some(&dict),
        Some(Arc::new(move || now)),
    );
    assert_eq!(reloaded.lookup_exact("とうきょう").len(), 1);
    assert_eq!(
        reloaded.lookup_exact("とうきょう")[0].surface,
        "リモート有効"
    );
    assert!(reloaded.lookup_exact("ふるい").is_empty());
    assert_eq!(reloaded.lookup_exact("にほんご").len(), 1);
    assert_eq!(reloaded.lookup_exact("にほんご")[0].surface, "ローカル新");
}

#[test]
fn ja_store_same_second_learn_after_forget_is_not_hidden() {
    let tmp = TempDir::new("same_sec_forget");
    let frozen = 1_750_000_000i64;
    let clk = Arc::new(move || frozen);
    let mut dict = JaDict::new();
    assert!(dict.open_buffer(build_standard_fixture()));

    let mut store = JaStore::new();
    store.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        Some(&dict),
        Some(clk.clone()),
    );
    store.learn("にほんご", "日本語A", true, None);
    store.forget();
    assert!(store.lookup_exact("にほんご").is_empty());

    store.learn("にほんご", "日本語B", true, None);
    assert_eq!(store.lookup_exact("にほんご").len(), 1);
    assert_eq!(store.lookup_exact("にほんご")[0].surface, "日本語B");
    store.save();

    let mut reloaded = JaStore::new();
    reloaded.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        Some(&dict),
        Some(clk),
    );
    assert_eq!(reloaded.lookup_exact("にほんご").len(), 1);
    assert_eq!(reloaded.lookup_exact("にほんご")[0].surface, "日本語B");
}

#[test]
fn ja_store_strips_utf8_bom_from_learned_and_forgotten_loaders() {
    let bom = "\u{FEFF}";
    let mozc_entries = JaStore::parse_mozc_learned_txt(&format!(
        "{bom}# SebType mozc_learned 1\nにほんご\t日本語\t1700000100\n"
    ));
    assert_eq!(mozc_entries.len(), 1);
    assert_eq!(mozc_entries[0].reading, "にほんご");
    assert_eq!(mozc_entries[0].surface, "日本語");
    assert_eq!(mozc_entries[0].last_time, 1_700_000_100);

    let tsv_entries = JaStore::parse_learned_tsv(&format!(
        "{bom}# SebType ja_learned 1\nとうきょう\t東京\t3\t1700000200\t0\n"
    ));
    assert_eq!(tsv_entries.len(), 1);
    assert_eq!(tsv_entries[0].reading, "とうきょう");
    assert_eq!(tsv_entries[0].surface, "東京");
    assert_eq!(tsv_entries[0].commits, 3);

    let forgotten = JaStore::parse_forgotten(&format!("{bom}1700000300\nphone\t1700000250\n"));
    assert_eq!(forgotten.here, 1_700_000_300);
    assert_eq!(forgotten.devices.get("phone"), Some(&1_700_000_250));

    let tmp = TempDir::new("bom_utf8");
    let udir = tmp.path.join("日本語ユーザー");
    fs::create_dir_all(&udir).unwrap();
    fs::write(
        udir.join("ja_bigrams.tsv"),
        format!("{bom}# SebType ja_bigrams 1\n私\t学生\t2\t1700000400\n"),
    )
    .unwrap();
    fs::write(
        udir.join("ja_migrated.stamp"),
        format!("{bom}migrated=1\nhalf_width_space=1\n"),
    )
    .unwrap();

    let mut store = JaStore::new();
    store.init(
        udir.to_string_lossy().into_owned(),
        "",
        None,
        Some(Arc::new(|| 1_700_000_500)),
    );
    assert_eq!(store.migrated_half_width_space(), Some(true));
    let next = store.lookup_next("私", 5);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].surface, "学生");
    assert_eq!(next[0].commits, 2);
}

#[test]
fn ja_store_reload_preserves_dirty_in_memory_bigrams() {
    let tmp = TempDir::new("dirty_bigrams");
    let mut store = JaStore::new();
    store.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(Arc::new(|| 1_700_000_600)),
    );
    store.learn_transition("東京", "駅", true, None);
    assert_eq!(store.lookup_next("東京", 5).len(), 1);
    assert!(!tmp.path.join("ja_bigrams.tsv").exists());

    store.reload();
    let after = store.lookup_next("東京", 5);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].surface, "駅");
    assert!(tmp.path.join("ja_bigrams.tsv").exists());
}

#[test]
fn ja_store_legacy_migration_fails_closed_on_unreadable_mozc_learned_txt() {
    let tmp = TempDir::new("fail_closed_mig");
    let udir = tmp.path.join("user");
    let mdir = tmp.path.join("mozc");
    fs::create_dir_all(mdir.join("mozc_learned.txt")).unwrap();

    let mut first = JaStore::new();
    first.init(
        udir.to_string_lossy().into_owned(),
        mdir.to_string_lossy().into_owned(),
        None,
        Some(Arc::new(|| 1_700_000_700)),
    );
    assert!(!udir.join("ja_migrated.stamp").exists());

    fs::remove_dir_all(mdir.join("mozc_learned.txt")).unwrap();
    fs::write(
        mdir.join("mozc_learned.txt"),
        "\u{FEFF}# SebType mozc_learned 1\nにほんご\t日本語\t1700000650\n",
    )
    .unwrap();
    let mut second = JaStore::new();
    second.init(
        udir.to_string_lossy().into_owned(),
        mdir.to_string_lossy().into_owned(),
        None,
        Some(Arc::new(|| 1_700_000_700)),
    );
    assert!(udir.join("ja_migrated.stamp").exists());
    let exact = second.lookup_exact("にほんご");
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].surface, "日本語");
}

#[test]
fn ja_store_forget_merges_disk_watermarks_and_fails_closed_before_deleting_local_files() {
    let tmp = TempDir::new("forget_wm_order");
    let mut store = JaStore::new();
    store.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(Arc::new(|| 1_700_000_900)),
    );
    store.learn("きしゃ", "汽車", true, None);
    store.save();
    assert!(tmp.path.join("ja_learned.tsv").exists());

    fs::create_dir_all(tmp.path.join("ja_learned.forgotten")).unwrap();
    store.forget();
    assert!(!store.forget_error().is_empty());
    assert!(tmp.path.join("ja_learned.tsv").exists());
    assert_eq!(store.lookup_exact("きしゃ").len(), 1);

    fs::remove_dir_all(tmp.path.join("ja_learned.forgotten")).unwrap();
    fs::write(
        tmp.path.join("ja_learned.forgotten"),
        "0\nphone\t1700000800\ntablet\t1700000750\n",
    )
    .unwrap();
    store.forget();
    assert!(store.forget_error().is_empty());
    assert!(!tmp.path.join("ja_learned.tsv").exists());
    let content = fs::read_to_string(tmp.path.join("ja_learned.forgotten")).unwrap();
    let parsed = JaStore::parse_forgotten(&content);
    assert!(parsed.here >= 1_700_000_900);
    assert_eq!(parsed.devices.get("phone"), Some(&1_700_000_800));
    assert_eq!(parsed.devices.get("tablet"), Some(&1_700_000_750));
}

#[test]
fn ja_store_reload_preserves_bigram_undo_when_save_fails() {
    let tmp = TempDir::new("bigram_undo_reload");
    let mut store = JaStore::new();
    store.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(Arc::new(|| 1_700_000_600)),
    );
    let mut undo = TransitionUndoRecord::default();
    store.learn_transition("東京", "駅", true, Some(&mut undo));
    store.save();
    assert!(tmp.path.join("ja_bigrams.tsv").exists());
    assert_eq!(store.lookup_next("東京", 5).len(), 1);

    fs::create_dir_all(tmp.path.join("ja_bigrams.tsv.tmp")).unwrap();
    store.rollback_learn(&[], &[undo]);
    assert!(store.lookup_next("東京", 5).is_empty());

    store.reload();
    assert!(store.lookup_next("東京", 5).is_empty());
}

// --- Rust Hardening Regression Tests (WAL truncation, invalid UTF-8, i64::MAX, .forgotten read error, symlinks) ---

#[test]
fn ja_store_hardening_truncated_wal_invalid_utf8_i64_max_and_forgotten_read_error() {
    let tmp = TempDir::new("hardening");
    let now = 1_750_000_000i64;
    let clk = Arc::new(move || now);

    // 1. Truncated WAL trailing line & invalid UTF-8 row never erase valid learned rows.
    let mut wal_bytes = Vec::new();
    wal_bytes.extend_from_slice("にほんご\t日本語\t2\t1750000000\t0\n".as_bytes());
    wal_bytes.extend_from_slice(b"\xFF\xFEinvalid_utf8\tfoo\t1\t1750000000\t0\n");
    wal_bytes.extend_from_slice("とうきょう\t東京\t1\t1750000000\t0\n".as_bytes());
    // Truncated trailing line (no '\n') must be ignored cleanly
    wal_bytes.extend_from_slice("おおさか\t大阪\t1\t1750000000".as_bytes());
    fs::write(tmp.path.join("ja_learned.wal"), &wal_bytes).unwrap();

    // Also test invalid UTF-8 inside ja_learned.tsv and leading '+' rejection
    let mut tsv_bytes = Vec::new();
    tsv_bytes.extend_from_slice(JaStore::HEADER.as_bytes());
    tsv_bytes.extend_from_slice("きょうと\t京都\t3\t1750000000\t0\n".as_bytes());
    tsv_bytes.extend_from_slice(b"bad\t\xFF\xFE\t1\t1750000000\t0\n");
    tsv_bytes.extend_from_slice("ぷらす\t拒否\t+1\t1750000000\t0\n".as_bytes());
    fs::write(tmp.path.join("ja_learned.tsv"), &tsv_bytes).unwrap();

    let mut store = JaStore::new();
    store.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    assert_eq!(store.lookup_exact("にほんご").len(), 1);
    assert_eq!(store.lookup_exact("とうきょう").len(), 1);
    assert_eq!(store.lookup_exact("きょうと").len(), 1);
    assert!(
        store.lookup_exact("おおさか").is_empty(),
        "truncated WAL line without newline must be ignored"
    );
    assert!(
        store.lookup_exact("ぷらす").is_empty(),
        "leading '+' integer must be rejected"
    );

    // 1b. Truncated WAL tail repair: reload -> learn (no save) -> reload must not glue the new
    //     record onto the damaged trailing line.
    store.learn("なごや", "名古屋", true, None);
    store.reload();
    let nagoya = store.lookup_exact("なごや");
    assert_eq!(nagoya.len(), 1);
    assert_eq!(nagoya[0].surface, "名古屋");
    assert!(store.lookup_exact("おおさか").is_empty());

    // 1c. next_codepoint must not panic on non-char-boundary offsets.
    let mut bad_pos = 1usize; // inside 3-byte 'あ'
    assert_eq!(next_codepoint("あいう", &mut bad_pos), 0);
    assert_eq!(bad_pos, "あいう".len());

    // 2. .forgotten read error on reload() preserves existing in-memory watermarks instead of reviving forgotten synced words.
    fs::create_dir_all(tmp.path.join("ja_learned")).unwrap();
    fs::write(
        tmp.path.join("ja_learned").join("phone.tsv"),
        format!("{}さっぽろ\t札幌\t2\t1749999000\t0\n", JaStore::HEADER),
    )
    .unwrap();
    store.reload();
    assert_eq!(store.lookup_exact("さっぽろ").len(), 1);
    store.forget();
    assert!(store.forget_error().is_empty());
    assert!(store.lookup_exact("さっぽろ").is_empty());

    // Replace ja_learned.forgotten with a directory to trigger a read error on reload()
    fs::remove_file(tmp.path.join("ja_learned.forgotten")).unwrap();
    fs::create_dir_all(tmp.path.join("ja_learned.forgotten")).unwrap();
    store.reload();
    assert!(
        store.lookup_exact("さっぽろ").is_empty(),
        "transient .forgotten read error on reload() must preserve watermarks and never revive forgotten synced words"
    );
    fs::remove_dir_all(tmp.path.join("ja_learned.forgotten")).unwrap();

    // 3. i64::MAX clock & poisoned i64::MAX timestamp never panic or overflow.
    let tmp_max = TempDir::new("i64_max");
    fs::write(
        tmp_max.path.join("ja_learned.forgotten"),
        format!("{}\n", i64::MAX),
    )
    .unwrap();
    let mut store_max = JaStore::new();
    store_max.init(
        tmp_max.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(Arc::new(|| i64::MAX)),
    );
    store_max.learn("てすと", "テスト", true, None);
    store_max.learn_transition("A", "B", true, None);
    store_max.remove_learned("てすと", "テスト");
    store_max.forget();

    // Poisoned i64::MAX in .forgotten on a normal clock does not overflow or block new learning after forget()
    let tmp_poison = TempDir::new("i64_max_poison");
    fs::write(
        tmp_poison.path.join("ja_learned.forgotten"),
        format!("{}\n", i64::MAX),
    )
    .unwrap();
    let mut store_poison = JaStore::new();
    store_poison.init(
        tmp_poison.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    store_poison.learn("てすと", "テスト", true, None);
    store_poison.forget();
    assert!(store_poison.forget_error().is_empty());
    store_poison.learn("てすと", "テスト後", true, None);
    let after_learn = store_poison.lookup_exact("てすと");
    assert_eq!(after_learn.len(), 1);
    assert_eq!(after_learn[0].surface, "テスト後");
    store_poison.reload();
    let after_reload = store_poison.lookup_exact("てすと");
    assert_eq!(
        after_reload.len(),
        1,
        "sanitized watermark after forget() must not suppress subsequent learning on reload"
    );
    assert_eq!(after_reload[0].surface, "テスト後");

    // 4. Fail-closed ProfileLock: when lock acquisition fails, destructive writes/deletes are
    //    refused and pending in-memory changes survive for retry once the lock becomes available.
    let tmp_lock = TempDir::new("lock_fail_closed");
    let mut lock_store = JaStore::new();
    lock_store.init(
        tmp_lock.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    lock_store.learn("きぞん", "既存", true, None);
    lock_store.save();
    let tsv_before = fs::read(tmp_lock.path.join("ja_learned.tsv")).unwrap();

    // Block lock acquisition cross-platform by replacing ja_learned.lock with a directory.
    let lock_path = tmp_lock.path.join("ja_learned.lock");
    let _ = fs::remove_file(&lock_path);
    fs::create_dir_all(&lock_path).unwrap();

    lock_store.learn("ほりゅう", "保留語", true, None);
    lock_store.learn_transition("既存", "保留語", true, None);
    lock_store.save();
    assert_eq!(
        fs::read(tmp_lock.path.join("ja_learned.tsv")).unwrap(),
        tsv_before,
        "save() must refuse to overwrite ja_learned.tsv when lock fails"
    );
    lock_store.forget();
    assert!(
        !lock_store.forget_error().is_empty(),
        "forget() must fail closed with an error when lock fails"
    );
    assert!(
        tmp_lock.path.join("ja_learned.tsv").exists(),
        "forget() must not delete ja_learned.tsv when lock fails"
    );

    // Restore lock file and retry save(): pending in-memory word + bigram must persist.
    fs::remove_dir_all(&lock_path).unwrap();
    lock_store.save();
    let mut lock_verify = JaStore::new();
    lock_verify.init(
        tmp_lock.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    assert_eq!(lock_verify.lookup_exact("きぞん").len(), 1);
    assert_eq!(lock_verify.lookup_exact("ほりゅう").len(), 1);
    assert_eq!(lock_verify.lookup_exact("ほりゅう")[0].surface, "保留語");
    assert_eq!(lock_verify.lookup_next("既存", 4).len(), 1);

    // 5. Concurrent instances: dropping an idle instance or compacting from a second instance
    //    reconciles on-disk TSV+WAL under lock without wiping other instances' learned entries
    //    or resurrecting rolled-back entries.
    let tmp_conc = TempDir::new("concurrent_stores");
    let mut store_a = JaStore::new();
    let mut store_b = JaStore::new();
    store_a.init(
        tmp_conc.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    store_b.init(
        tmp_conc.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );

    // 5a. Instance A learns, idle instance B saves (e.g., on Drop) -> A's word survives.
    store_a.learn("しんご", "新語", true, None);
    store_b.save();
    let mut check1 = JaStore::new();
    check1.init(
        tmp_conc.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    assert_eq!(check1.lookup_exact("しんご").len(), 1);
    assert_eq!(check1.lookup_exact("しんご")[0].surface, "新語");

    // 5b. Instance A learns another word, instance B learns a different word and compacts -> both survive.
    store_a.learn("あたらしい", "新しい", true, None);
    store_b.learn("べつご", "別語", true, None);
    store_b.save();
    let mut check2 = JaStore::new();
    check2.init(
        tmp_conc.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    assert_eq!(check2.lookup_exact("しんご").len(), 1);
    assert_eq!(check2.lookup_exact("あたらしい").len(), 1);
    assert_eq!(check2.lookup_exact("べつご").len(), 1);

    // 5c. Instance A learns and rolls back via undo while instance B learns -> rollback does not
    //     resurrect the undone word AND preserves instance B's word.
    let mut undo_rec = LearnUndoRecord::default();
    store_a.learn("とりけし", "取消", true, Some(&mut undo_rec));
    store_b.learn("のこる", "残る", true, None);
    store_a.rollback_learn(&[undo_rec], &[]);
    let mut check3 = JaStore::new();
    check3.init(
        tmp_conc.path.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk),
    );
    assert!(
        check3.lookup_exact("とりけし").is_empty(),
        "rolled-back entry must not be resurrected from WAL during save()"
    );
    assert_eq!(check3.lookup_exact("のこる").len(), 1);
    assert_eq!(check3.lookup_exact("のこる")[0].surface, "残る");
}

#[cfg(unix)]
#[test]
fn ja_store_follows_symlinked_sync_dirs() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new("symlink_sync");
    let real_sync = tmp.path.join("external_sync");
    fs::create_dir_all(&real_sync).unwrap();
    let now = 1_750_000_000i64;
    fs::write(
        real_sync.join("laptop.tsv"),
        format!("{}しんく\t同期語\t2\t{}\t0\n", JaStore::HEADER, now - 10),
    )
    .unwrap();

    let udir = tmp.path.join("user");
    fs::create_dir_all(&udir).unwrap();
    symlink(&real_sync, udir.join("ja_learned")).unwrap();

    let mut store = JaStore::new();
    store.init(
        udir.to_string_lossy().into_owned(),
        "",
        None,
        Some(Arc::new(move || now)),
    );
    let matches = store.lookup_exact("しんく");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].surface, "同期語");
}

// --- 5. Full Engine PC & Touch Tests ---

#[test]
fn japanese_engine_pc_conversion_segments_resize_partial_commit_f6_to_f10_and_undo() {
    let tmp = TempDir::new("pc_engine");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();

    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };

    let mut eng = make_japanese(&paths);
    assert!(eng.available());

    type_ascii(eng.as_mut(), "watashihagakuseidesu");
    assert!(eng.composing());
    assert_eq!(eng.preedit().text(), "わたしはがくせいです");

    eng.key(&Key::press(K_SPACE, 0));
    let pre = eng.preedit();
    assert_eq!(pre.segments.len(), 2);
    assert_eq!(pre.segments[0].text, "私は");
    assert!(pre.segments[0].highlight);
    assert_eq!(pre.segments[1].text, "学生です");
    assert!(!pre.segments[1].highlight);

    eng.key(&Key::press(K_DOWN, modifier::CTRL));
    assert_eq!(eng.take_commit(), "私は");
    assert!(eng.composing());
    assert_eq!(eng.preedit().text(), "学生です");

    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "学生です");
    assert!(!eng.composing());

    eng.set_context("別のテキスト", "", false);
    assert!(!eng.key(&Key::press(K_BACK_SPACE, modifier::CTRL)));

    eng.set_context("私は学生です", "", false);
    assert!(eng.key(&Key::press(K_BACK_SPACE, modifier::CTRL)));
    assert_eq!(eng.take_edit().delete_before, 4);
    assert!(eng.composing());
    assert_eq!(eng.preedit().text(), "学生です");

    eng.key(&Key::press(K_ESCAPE, 0));
    assert_eq!(eng.preedit().text(), "がくせいです");
    eng.key(&Key::press(K_ESCAPE, 0));
    assert!(!eng.composing());

    type_ascii(eng.as_mut(), "nihongo");
    eng.key(&Key::press(K_F7, 0));
    assert_eq!(eng.preedit().text(), "ニホンゴ");
    eng.key(&Key::press(K_F8, 0));
    assert_eq!(eng.preedit().text(), "ﾆﾎﾝｺﾞ");
    eng.key(&Key::press(K_F9, 0));
    assert_eq!(eng.preedit().text(), "ｎｉｈｏｎｇｏ");
    eng.key(&Key::press(K_F9, 0));
    assert_eq!(eng.preedit().text(), "ＮＩＨＯＮＧＯ");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "nihongo");
    eng.key(&Key::press(K_F6, 0));
    assert_eq!(eng.preedit().text(), "にほんご");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "にほんご");

    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.take_commit(), "　");
    eng.key(&Key::press(K_SPACE, modifier::CTRL));
    assert_eq!(eng.take_commit(), " ");
    let s = Settings {
        half_width_space: Some(true),
        ..Settings::default()
    };
    eng.apply_settings(&s, true);
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.take_commit(), " ");
    eng.key(&Key::press(K_SPACE, modifier::SHIFT));
    assert_eq!(eng.take_commit(), "　");
}

#[test]
fn japanese_engine_touch_mixed_conversion_brackets_zero_query_and_undo() {
    let tmp = TempDir::new("touch_engine");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();

    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };

    let mut eng = make_japanese(&paths);
    assert!(eng.available());

    type_ascii(eng.as_mut(), "kakko");
    let cands = eng.candidates(20);
    let bracket_idx = cands
        .iter()
        .position(|c| c.text == "「」")
        .expect("bracket pair missing") as i32;
    eng.select_at(bracket_idx);
    assert_eq!(eng.take_commit(), "「」");
    assert_eq!(eng.take_edit().cursor, -1);

    let nexts = eng.candidates(10);
    assert!(!nexts.is_empty());

    assert!(eng.undo());
    let undo_edit = eng.take_edit();
    assert_eq!(undo_edit.delete_before, 1);
    assert_eq!(undo_edit.delete_after, 1);
    assert!(eng.composing());
    assert_eq!(eng.preedit().text(), "かっこ");

    eng.flush_input();
    assert_eq!(eng.take_commit(), "kakko");
    assert!(!eng.composing());

    eng.set_field(Field::Password);
    type_ascii(eng.as_mut(), "a1!");
    assert_eq!(eng.take_commit(), "a1!");
}

#[test]
fn japanese_engine_pc_segment_navigation_resize_f2_prediction_and_ctrl_delete() {
    let tmp = TempDir::new("pc_extra");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();

    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };

    let mut eng = make_japanese(&paths);
    assert!(eng.available());

    type_ascii(eng.as_mut(), "watashihagakuseidesu");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().segments.len(), 2);
    assert!(eng.preedit().segments[0].highlight);
    eng.key(&Key::press(K_RIGHT, 0));
    assert!(eng.preedit().segments[1].highlight);
    eng.key(&Key::press(K_LEFT, 0));
    assert!(eng.preedit().segments[0].highlight);
    eng.key(&Key::press(K_LEFT, modifier::SHIFT));
    assert_eq!(eng.preedit().segments[0].text, "私");
    eng.key(&Key::press(K_ESCAPE, 0));
    eng.key(&Key::press(K_ESCAPE, 0));

    type_ascii(eng.as_mut(), "watashi");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "私");
    {
        let p1 = eng.page();
        assert!(!p1.is_empty());
        assert_eq!(p1.cursor, 0);
        assert_eq!(p1.labels[0], "1. ");
        assert_eq!(p1.items[0].text, "私");
    }
    eng.key(&Key::press(K_SPACE, 0));
    assert!(!eng.page().is_empty());
    assert_eq!(eng.page().cursor, 1);
    assert_eq!(eng.preedit().text(), "渡し");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "渡し");

    type_ascii(eng.as_mut(), "watashi");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "渡し");
    eng.key(&Key::press(K_ESCAPE, 0));
    eng.key(&Key::press(K_F2, 0));
    assert_eq!(eng.preedit().text(), "私");
    eng.key(&Key::press(K_ESCAPE, 0));

    eng.key(&Key::press(K_TAB, 0));
    assert!(!eng.page().is_empty());
    assert_eq!(eng.page().items[0].text, "渡し");
    assert!(eng.page().items[0].learned);
    eng.key(&Key::press(K_DELETE, modifier::CTRL));
    eng.key(&Key::press(K_ESCAPE, 0));
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "私");
    eng.key(&Key::press(K_ESCAPE, 0));
    eng.key(&Key::press(K_ESCAPE, 0));

    eng.key(&Key::press(b'G' as u32, modifier::SHIFT));
    type_ascii(eng.as_mut(), "oogle");
    assert_eq!(eng.preedit().text(), "Google");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "Google");
}

#[test]
fn japanese_engine_learning_off_allows_ctrl_delete_and_prediction_undo_restores_selection() {
    let tmp = TempDir::new("incog_undo");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();
    let user_dir = tmp.path.join("user");

    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: user_dir.to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };

    let mut eng = make_japanese(&paths);
    assert!(eng.available());

    type_ascii(eng.as_mut(), "watashi");
    eng.key(&Key::press(K_SPACE, 0));
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "渡し");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "渡し");
    eng.save();
    assert!(!user_dir.join("ja_learned.wal").exists());

    eng.apply_settings(&Settings::default(), false);
    type_ascii(eng.as_mut(), "watashi");
    eng.key(&Key::press(K_TAB, 0));
    assert!(!eng.page().is_empty());
    assert_eq!(eng.page().items[0].text, "渡し");

    // Prediction commit + undo restores selection without recording new learning.
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "渡し");
    eng.set_context("渡し", "", false);
    assert!(eng.key(&Key::press(K_BACK_SPACE, modifier::CTRL)));
    assert_eq!(eng.take_edit().delete_before, 2);
    assert!(eng.highlighted() >= 0);

    // Ctrl+Delete still forgets existing learned {L} items even when learning == false.
    assert_eq!(eng.page().items[0].text, "渡し");
    assert!(eng.page().items[0].learned);
    eng.key(&Key::press(K_DELETE, modifier::CTRL));
    assert_ne!(eng.page().items[0].text, "渡し");
    eng.key(&Key::press(K_RETURN, 0));
    assert!(!eng.take_commit().is_empty());
    assert!(!eng.composing());

    // After forgetting, Space conversion falls back to the unlearned dictionary top candidate.
    type_ascii(eng.as_mut(), "watashi");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "私");
    eng.clear();
}

#[test]
fn ja_lattice_touch_predict_preserves_symbols_when_many_candidates_exist() {
    let mut b = MiniJaDictBuilder::new();
    b.add_entry("かっこ", "括弧", 1, 1, 3000);
    for i in 0..35 {
        let mut suffix = String::new();
        append_utf8(0x3042 + (i % 35) as u32, &mut suffix);
        b.add_entry(
            &format!("かっこ{suffix}"),
            &format!("括弧{i}"),
            1,
            1,
            3100 + i as i16 * 10,
        );
    }
    b.add_symbol("かっこ", "「」", "鉤括弧", 0, -1);

    let mut dict = JaDict::new();
    assert!(dict.open_buffer(b.build()));
    let mut lat = JaLattice::new();
    lat.init(Some(Arc::new(dict)), true);

    let preds = lat.predict(
        "かっこ",
        "kakko",
        None,
        true,
        30,
        false,
        PrevContext::default(),
    );
    assert!(preds
        .iter()
        .any(|p| p.text == "「」" && p.cursor_offset == -1));
}

#[test]
fn japanese_engine_touch_space_editable_conversion_resize_and_cancel() {
    let tmp = TempDir::new("touch_space_conv");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();

    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };

    let mut eng = make_japanese(&paths);
    assert!(eng.available());

    type_ascii(eng.as_mut(), "watashihagakuseidesu");
    eng.key(&Key::press(K_SPACE, 0));
    assert!(eng.take_commit().is_empty());
    assert!(eng.composing());
    let pre = eng.preedit();
    assert_eq!(pre.segments.len(), 2);
    assert_eq!(pre.segments[0].text, "私は");
    assert!(pre.segments[0].highlight);
    assert_eq!(eng.highlighted(), 0);

    eng.key(&Key::press(K_LEFT, 0));
    assert_eq!(eng.preedit().segments[0].text, "私");

    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().segments[0].text, "渡し");
    assert_eq!(eng.highlighted(), 1);

    eng.key(&Key::press(K_BACK_SPACE, 0));
    assert_eq!(eng.preedit().text(), "わたしはがくせいです");
    assert_eq!(eng.highlighted(), -1);

    eng.key(&Key::press(K_SPACE, 0));
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "私は学生です");
    assert!(!eng.composing());
}

#[test]
fn japanese_engine_conversion_ctrl_delete_undo_rollback_prediction_f10_and_partial_undo() {
    let tmp = TempDir::new("conv_ctrl_del_undo");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();

    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };

    let mut eng = make_japanese(&paths);
    assert!(eng.available());

    type_ascii(eng.as_mut(), "watashi");
    eng.key(&Key::press(K_SPACE, 0));
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "渡し");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "渡し");
    eng.set_context("渡し", "", false);
    assert!(eng.key(&Key::press(K_BACK_SPACE, modifier::CTRL)));
    assert_eq!(eng.take_edit().delete_before, 2);
    eng.key(&Key::press(K_ESCAPE, 0));
    eng.key(&Key::press(K_ESCAPE, 0));

    type_ascii(eng.as_mut(), "watashi");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "私");
    eng.key(&Key::press(K_SPACE, 0));
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "渡し");

    type_ascii(eng.as_mut(), "watashi");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "渡し");
    eng.key(&Key::press(K_DELETE, modifier::CTRL));
    assert_eq!(eng.preedit().text(), "私");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "私");

    type_ascii(eng.as_mut(), "nihongo");
    eng.key(&Key::press(K_TAB, 0));
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "nihongo");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "nihongo");

    type_ascii(eng.as_mut(), "watashihagakuseidesu");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().segments.len(), 2);
    eng.key(&Key::press(K_DOWN, modifier::CTRL));
    assert_eq!(eng.take_commit(), "私は");
    assert_eq!(eng.preedit().text(), "学生です");
    assert!(eng.undo());
    assert_eq!(eng.take_edit().delete_before, 2);
    assert_eq!(eng.preedit().segments.len(), 2);
    assert_eq!(eng.preedit().text(), "私は学生です");
}

#[test]
fn japanese_engine_long_440_char_input_still_enters_conversion() {
    let tmp = TempDir::new("long440");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();

    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };

    let mut eng = make_japanese(&paths);
    assert!(eng.available());

    for _ in 0..440 {
        type_ascii(eng.as_mut(), "ka");
    }
    eng.key(&Key::press(K_SPACE, 0));
    assert!(eng.composing());
    let pre = eng.preedit();
    assert!(!pre.segments.is_empty());
    assert!(!pre.text().is_empty());
    assert!(pre.segments[0].highlight);
}

#[test]
fn japanese_engine_clamps_page_size_to_one_through_ten() {
    let tmp = TempDir::new("page_clamp");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();
    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };
    let mut eng = make_japanese(&paths);
    assert!(eng.available());
    assert_eq!(eng.page_size(), 6);

    let mut s = Settings {
        page_size: 25,
        ..Settings::default()
    };
    eng.apply_settings(&s, false);
    assert_eq!(eng.page_size(), 10);

    s.page_size = 0;
    eng.apply_settings(&s, false);
    assert_eq!(eng.page_size(), 1);

    s.page_size = 8;
    eng.apply_settings(&s, false);
    assert_eq!(eng.page_size(), 8);
}

#[test]
fn japanese_engine_failed_migration_shutdown_does_not_create_empty_learned_tsv() {
    let tmp = TempDir::new("failed_mig_shutdown");
    let udir = tmp.path.join("user");
    let mdir = tmp.path.join("mozc");
    fs::create_dir_all(mdir.join("mozc_learned.txt")).unwrap();

    {
        let _eng = make_japanese(&JapanesePaths {
            user_dir: udir.to_string_lossy().into_owned(),
            legacy_mozc_dir: mdir.to_string_lossy().into_owned(),
            ..Default::default()
        });
    }
    assert!(!udir.join("ja_migrated.stamp").exists());
    assert!(!udir.join("ja_learned.tsv").exists());

    fs::remove_dir_all(mdir.join("mozc_learned.txt")).unwrap();
    fs::write(
        mdir.join("mozc_learned.txt"),
        "# SebType mozc_learned 1\nにほんご\t日本語\t1700000650\n",
    )
    .unwrap();
    {
        let _eng = make_japanese(&JapanesePaths {
            user_dir: udir.to_string_lossy().into_owned(),
            legacy_mozc_dir: mdir.to_string_lossy().into_owned(),
            ..Default::default()
        });
    }
    assert!(udir.join("ja_migrated.stamp").exists());
    assert!(udir.join("ja_learned.tsv").exists());

    let mut verify = JaStore::new();
    verify.init(
        udir.to_string_lossy().into_owned(),
        "",
        None,
        Some(Arc::new(|| 1_700_000_700)),
    );
    let exact = verify.lookup_exact("にほんご");
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].surface, "日本語");
}

#[test]
fn ja_lattice_katakana_mode_predict_prioritizes_exact_and_katakana_completions() {
    let tmp = TempDir::new("kata_predict");
    let mut b = MiniJaDictBuilder::new();
    b.add_entry("にほんご", "日本語", 1, 1, 2600);
    b.add_entry("わたし", "私", 1, 1, 3000);
    b.add_entry("わたし", "渡し", 1, 1, 5200);
    b.add_entry("かめ", "亀", 1, 1, 3000);
    b.add_entry("かめら", "カメラ", 1, 1, 3000);
    b.add_entry("かめらまん", "カメラマン", 1, 1, 3400);
    b.add_entry("こんぴゅーた", "コンピュータ", 1, 1, 3200);
    b.add_entry("にほん", "日本", 5, 5, 2400);
    b.add_entry("にほん", "ニホン", 1, 1, 4800);
    b.add_entry("にほんざる", "ニホンザル", 1, 1, 6200);

    let mut dict = JaDict::new();
    assert!(dict.open_buffer(b.build()));
    let dict = Arc::new(dict);
    let mut lat = JaLattice::new();
    lat.init(Some(Arc::clone(&dict)), true);

    fs::write(
        tmp.path.join("ja_my_words.tsv"),
        "せぶ\tセブタイプ\t固有名詞\n",
    )
    .unwrap();
    let mut store = JaStore::new();
    store.init(
        tmp.path.to_string_lossy().into_owned(),
        "",
        Some(&dict),
        None,
    );
    store.learn("わたし", "私", true, None);

    let nihongo_kata = lat.predict(
        "にほんご",
        "nihongo",
        Some(&store),
        true,
        12,
        true,
        PrevContext::default(),
    );
    assert_eq!(nihongo_kata[0].text, "ニホンゴ");
    assert!(nihongo_kata.iter().any(|c| c.text == "日本語"));

    let nihongo_hira = lat.predict(
        "にほんご",
        "nihongo",
        Some(&store),
        true,
        12,
        false,
        PrevContext::default(),
    );
    assert_eq!(nihongo_hira[0].text, "日本語");

    let watashi_kata = lat.predict(
        "わたし",
        "watashi",
        Some(&store),
        true,
        12,
        true,
        PrevContext::default(),
    );
    assert_eq!(watashi_kata[0].text, "ワタシ");
    let watashi_hira = lat.predict(
        "わたし",
        "watashi",
        Some(&store),
        true,
        12,
        false,
        PrevContext::default(),
    );
    assert_eq!(watashi_hira[0].text, "私");

    let kamera_kata = lat.predict(
        "かめら",
        "kamera",
        Some(&store),
        true,
        12,
        true,
        PrevContext::default(),
    );
    assert_eq!(kamera_kata[0].text, "カメラ");
    assert_eq!(kamera_kata[1].text, "カメラマン");

    let konpyu_kata = lat.predict(
        "こんぴゅ",
        "konpyu",
        Some(&store),
        true,
        12,
        true,
        PrevContext::default(),
    );
    assert_eq!(konpyu_kata[0].text, "コンピュータ");
    assert_eq!(konpyu_kata[1].text, "コンピュ");

    let nihon_kata = lat.predict(
        "にほん",
        "nihon",
        Some(&store),
        true,
        12,
        true,
        PrevContext::default(),
    );
    assert_eq!(nihon_kata[0].text, "ニホン");

    let sebu_kata = lat.predict(
        "せぶ",
        "sebu",
        Some(&store),
        true,
        12,
        true,
        PrevContext::default(),
    );
    assert_eq!(sebu_kata[0].text, "セブタイプ");
    assert!(sebu_kata[0].my_word);

    // 7. Many non-katakana My Words (>30) must not crowd out katakana My Word ("カメラマン")
    {
        let tmp_crowd = TempDir::new("kata_crowd_nonkata");
        let mut mw = String::new();
        for i in 0..35 {
            let mut sfx = String::new();
            append_utf8(0x3042 + i as u32, &mut sfx);
            mw.push_str(&format!("かめ{sfx}\t亀{i}\t名詞\n"));
        }
        mw.push_str("かめらまん\tカメラマン\t名詞\n");
        fs::write(tmp_crowd.path.join("ja_my_words.tsv"), &mw).unwrap();
        let mut crowd_store = JaStore::new();
        crowd_store.init(
            tmp_crowd.path.to_string_lossy().into_owned(),
            "",
            Some(&dict),
            None,
        );
        for limit in [18, 30] {
            let preds = lat.predict(
                "かめ",
                "kame",
                Some(&crowd_store),
                true,
                limit,
                true,
                PrevContext::default(),
            );
            assert_eq!(preds[0].text, "カメラマン");
            assert!(preds.iter().any(|c| c.text == "カメ"));
        }
    }

    // 8. Many katakana My Words (>30) must still reserve a slot for exact "カメ"
    {
        let tmp_full = TempDir::new("kata_crowd_exact");
        let mut mw = String::new();
        for i in 0..35 {
            let mut sfx_h = String::new();
            let mut sfx_k = String::new();
            append_utf8(0x3042 + i as u32, &mut sfx_h);
            append_utf8(0x30A2 + i as u32, &mut sfx_k);
            mw.push_str(&format!("かめ{sfx_h}\tカメ{sfx_k}\t名詞\n"));
        }
        fs::write(tmp_full.path.join("ja_my_words.tsv"), &mw).unwrap();
        let mut full_store = JaStore::new();
        full_store.init(
            tmp_full.path.to_string_lossy().into_owned(),
            "",
            Some(&dict),
            None,
        );
        for limit in [18, 30] {
            let preds = lat.predict(
                "かめ",
                "kame",
                Some(&full_store),
                true,
                limit,
                true,
                PrevContext::default(),
            );
            assert_eq!(preds.len() as i32, limit);
            assert!(preds.iter().any(|c| c.text == "カメ"));
        }
    }

    // 9. Same-reading katakana variant (ヰタ) stays below exact katakana (イタ)
    {
        let mut vb = MiniJaDictBuilder::new();
        vb.add_entry("いた", "板", 1, 1, 2800);
        vb.add_entry("いた", "ヰタ", 1, 1, 3200);
        vb.add_entry("いた", "イタ", 1, 1, 6500);
        let mut vdict = JaDict::new();
        assert!(vdict.open_buffer(vb.build()));
        let mut vlat = JaLattice::new();
        vlat.init(Some(Arc::new(vdict)), true);

        let preds = vlat.predict("いた", "ita", None, true, 12, true, PrevContext::default());
        assert_eq!(preds[0].text, "イタ");
        assert_eq!(preds[1].text, "ヰタ");

        let convs = vlat.convert_n_best("いた", None, true, 5, true, PrevContext::default());
        assert_eq!(convs[0].segments[0].surface, "イタ");
        assert_eq!(convs[1].segments[0].surface, "ヰタ");
    }
}

#[test]
fn japanese_engine_katakana_mode_pc_ranking_conversion_and_mid_composition_toggle() {
    let tmp = TempDir::new("kata_pc");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();

    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };

    let mut eng = make_japanese(&paths);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    eng.set_alternate(true);
    assert!(eng.alternate());
    type_ascii(eng.as_mut(), "nihongo");
    assert_eq!(eng.preedit().text(), "ニホンゴ");
    assert_eq!(eng.candidates(10)[0].text, "ニホンゴ");

    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "ニホンゴ");
    let pg = eng.page();
    assert_eq!(pg.items[0].text, "ニホンゴ");
    assert_eq!(pg.cursor, 0);

    eng.set_alternate(false);
    assert_eq!(eng.preedit().text(), "日本語");
    assert_eq!(eng.page().items[0].text, "日本語");
    assert_eq!(eng.page().cursor, 0);

    eng.set_alternate(true);
    assert_eq!(eng.preedit().text(), "ニホンゴ");
    assert_eq!(eng.page().items[0].text, "ニホンゴ");
    assert_eq!(eng.page().cursor, 0);

    eng.key(&Key::press(K_SPACE, 0));
    let pg = eng.page();
    assert_eq!(pg.items[0].text, "ニホンゴ");
    assert_eq!(pg.items[1].text, "日本語");
    assert_eq!(pg.cursor, 1);
    assert_eq!(eng.preedit().text(), "日本語");

    eng.set_alternate(false);
    assert_eq!(eng.preedit().text(), "日本語");
    assert!(!eng.aux().is_empty());
    assert_eq!(eng.page().items[0].text, "日本語");
    assert_eq!(eng.page().cursor, 0);

    eng.set_alternate(true);
    assert_eq!(eng.preedit().text(), "ニホンゴ");
    assert!(!eng.aux().is_empty());
    assert_eq!(eng.page().items[0].text, "ニホンゴ");
    assert_eq!(eng.page().cursor, 0);
    eng.key(&Key::press(K_ESCAPE, 0));
    eng.key(&Key::press(K_ESCAPE, 0));

    eng.set_alternate(false);
    type_ascii(eng.as_mut(), "watashi");
    assert_eq!(eng.candidates(10)[0].text, "私");

    assert!(eng.key(&Key::press(0xff26, 0)));
    assert!(eng.alternate());
    assert_eq!(eng.preedit().text(), "ワタシ");
    assert_eq!(eng.candidates(10)[0].text, "ワタシ");

    assert!(eng.key(&Key::press(0xff25, 0)));
    assert!(!eng.alternate());
    assert_eq!(eng.preedit().text(), "わたし");
    assert_eq!(eng.candidates(10)[0].text, "私");
    eng.key(&Key::press(K_ESCAPE, 0));

    type_ascii(eng.as_mut(), "nihongo");
    eng.key(&Key::press(K_TAB, 0));
    assert_eq!(eng.page().items[0].text, "日本語");
    assert_eq!(eng.preedit().text(), "日本語");

    eng.set_alternate(true);
    assert_eq!(eng.page().items[0].text, "ニホンゴ");
    assert_eq!(eng.preedit().text(), "ニホンゴ");

    eng.set_alternate(false);
    assert_eq!(eng.page().items[0].text, "日本語");
    assert_eq!(eng.preedit().text(), "日本語");
    eng.key(&Key::press(K_ESCAPE, 0));
    eng.key(&Key::press(K_ESCAPE, 0));

    eng.set_alternate(true);
    type_ascii(eng.as_mut(), "watashihagakuseidesu");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "ワタシハガクセイデス");
    eng.key(&Key::press(K_LEFT, modifier::SHIFT));
    assert_eq!(eng.preedit().text(), "ワタシハガクセイデス");
    assert_eq!(eng.preedit().segments.len(), 2);
    assert_eq!(eng.preedit().segments[0].text, "ワタシハガクセイデ");
    assert_eq!(eng.preedit().segments[1].text, "ス");
}

#[test]
fn japanese_engine_katakana_mode_touch_ranking_conversion_and_mid_composition_toggle() {
    let tmp = TempDir::new("kata_touch");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();

    let paths = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };

    let mut eng = make_japanese(&paths);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    type_ascii(eng.as_mut(), "nihongo");
    assert_eq!(eng.preedit().text(), "にほんご");
    assert_eq!(eng.candidates(10)[0].text, "日本語");

    eng.set_alternate(true);
    assert!(eng.alternate());
    assert_eq!(eng.preedit().text(), "ニホンゴ");
    assert_eq!(eng.candidates(10)[0].text, "ニホンゴ");

    eng.set_alternate(false);
    assert!(!eng.alternate());
    assert_eq!(eng.preedit().text(), "にほんご");
    assert_eq!(eng.candidates(10)[0].text, "日本語");
    eng.clear();

    eng.set_alternate(true);
    type_ascii(eng.as_mut(), "watashihagakuseidesu");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "ワタシハガクセイデス");
    assert_eq!(eng.candidates(10)[0].text, "ワタシハガクセイデス");

    eng.set_alternate(false);
    assert_eq!(eng.preedit().text(), "私は学生です");
    assert_eq!(eng.candidates(10)[0].text, "私は");

    eng.set_alternate(true);
    assert_eq!(eng.preedit().text(), "ワタシハガクセイデス");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "ワタシハガクセイデス");

    eng.set_alternate(false);
    type_ascii(eng.as_mut(), "nihongo");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "日本語");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "日本語");

    eng.set_alternate(true);
    assert!(eng.undo());
    assert!(eng.alternate());
    assert_eq!(eng.preedit().text(), "ニホンゴ");
    assert_eq!(eng.candidates(10)[0].text, "ニホンゴ");

    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "ニホンゴ");
    eng.set_alternate(false);
    assert!(eng.undo());
    assert!(!eng.alternate());
    assert_eq!(eng.preedit().text(), "日本語");
    assert_eq!(eng.candidates(10)[0].text, "日本語");
}

#[test]
fn japanese_engine_pc_aux_displays_raw_romaji_across_states_and_touch_stays_empty() {
    let tmp = TempDir::new("aux_romaji");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();

    let mut eng = make_japanese(&JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("pc_user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    assert!(eng.aux().is_empty());

    type_ascii(eng.as_mut(), "nihongo");
    assert_eq!(eng.preedit().text(), "にほんご");
    assert!(!eng.page().is_empty());
    assert_eq!(eng.aux(), "nihongo");

    eng.key(&Key::press(K_BACK_SPACE, 0));
    type_ascii(eng.as_mut(), "g");
    assert_eq!(eng.preedit().text(), "にほんg");
    assert!(!eng.page().is_empty());
    assert_eq!(eng.aux(), "nihong");

    type_ascii(eng.as_mut(), "o");
    assert_eq!(eng.preedit().text(), "にほんご");
    assert_eq!(eng.aux(), "nihongo");
    eng.set_alternate(true);
    assert_eq!(eng.preedit().text(), "ニホンゴ");
    assert_eq!(eng.aux(), "nihongo");
    eng.set_alternate(false);
    assert_eq!(eng.preedit().text(), "にほんご");
    assert_eq!(eng.aux(), "nihongo");

    let total_pred = eng.candidates(100).len();
    assert!(total_pred >= 2);
    eng.key(&Key::press(K_TAB, 0));
    assert_eq!(eng.aux(), format!("nihongo  1/{total_pred}"));
    eng.key(&Key::press(K_DOWN, 0));
    assert_eq!(eng.aux(), format!("nihongo  2/{total_pred}"));
    eng.key(&Key::press(K_ESCAPE, 0));
    assert_eq!(eng.aux(), "nihongo");

    eng.key(&Key::press(K_SPACE, 0));
    let aux_after_first_space = eng.aux();
    let pg_first = eng.page();
    assert!(pg_first.items.len() >= 2);
    assert_eq!(pg_first.cursor, 0);
    let total_conv = eng.candidates(100).len();
    assert_eq!(aux_after_first_space, format!("nihongo  1/{total_conv}"));
    assert_eq!(eng.aux(), aux_after_first_space);

    eng.key(&Key::press(K_SPACE, 0));
    let aux_before_page = eng.aux();
    let pg = eng.page();
    assert!(pg.items.len() >= 2);
    assert_eq!(pg.cursor, 1);
    assert_eq!(aux_before_page, format!("nihongo  2/{total_conv}"));
    assert_eq!(eng.aux(), aux_before_page);

    eng.key(&Key::press(K_ESCAPE, 0));
    assert_eq!(eng.aux(), "nihongo");
    eng.key(&Key::press(K_ESCAPE, 0));
    assert!(eng.aux().is_empty());
    assert!(eng.page().is_empty());

    type_ascii(eng.as_mut(), "k");
    let k_page = eng.page();
    assert_eq!(k_page.is_empty(), eng.aux().is_empty());
    assert_eq!(k_page.items.len(), 1);
    assert_eq!(k_page.items[0].text, "k");
    assert_eq!(eng.aux(), "k");
    eng.key(&Key::press(K_BACK_SPACE, 0));
    assert!(eng.aux().is_empty());
    assert!(eng.page().is_empty());

    type_ascii(eng.as_mut(), "watashihagakuseidesu");
    assert_eq!(eng.aux(), "watashihagakuseidesu");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().segments.len(), 2);
    assert!(eng.aux().starts_with("watashiha  1/"));
    assert!(!eng.page().is_empty());

    eng.key(&Key::press(K_SPACE, 0));
    assert!(eng.aux().starts_with("watashiha  2/"));
    assert!(!eng.page().is_empty());

    eng.key(&Key::press(K_RIGHT, 0));
    assert!(eng.aux().starts_with("gakuseidesu  1/"));
    assert!(!eng.page().is_empty());

    eng.key(&Key::press(K_SPACE, 0));
    assert!(eng.aux().starts_with("gakuseidesu  2/"));
    assert!(!eng.page().is_empty());

    eng.key(&Key::press(K_LEFT, modifier::SHIFT));
    assert!(eng.aux().starts_with("gakuseide  1/"));
    eng.key(&Key::press(K_SPACE, 0));
    assert!(eng.aux().starts_with("gakuseide  2/"));

    eng.key(&Key::press(K_F7, 0));
    assert!(eng.aux().is_empty());
    eng.key(&Key::press(K_SPACE, 0));
    assert!(eng.aux().starts_with("gakuseide  2/"));

    eng.key(&Key::press(K_HOME, 0));
    eng.key(&Key::press(K_DOWN, modifier::CTRL));
    let n_rem = eng.candidates(100).len();
    assert_eq!(eng.aux(), format!("gakuseide  1/{n_rem}"));
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.aux(), format!("gakuseide  2/{n_rem}"));
    eng.clear();

    let mut touch_eng = make_japanese(&JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("touch_user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    });
    assert!(touch_eng.available());
    touch_eng.apply_settings(&Settings::default(), false);
    assert!(touch_eng.aux().is_empty());
    type_ascii(touch_eng.as_mut(), "nihongo");
    assert!(!touch_eng.candidates(10).is_empty());
    assert!(touch_eng.aux().is_empty());
    touch_eng.key(&Key::press(K_SPACE, 0));
    assert!(touch_eng.aux().is_empty());
    touch_eng.key(&Key::press(K_SPACE, 0));
    assert!(touch_eng.aux().is_empty());
}

#[test]
fn japanese_engine_full_dict_katakana_mode_exact_ita_beats_same_reading_variant_and_apk_offset() {
    let ja_dict = repo_ja_dict();
    assert!(
        ja_dict.exists(),
        "data/japanese/ja.dict missing at {}",
        ja_dict.display()
    );
    let tmp = TempDir::new("kata_full_dict");

    // Verify real data/japanese/ja.dict opens zero-copy at 4-byte-aligned APK subfile offset 4100
    {
        let raw_bytes = fs::read(&ja_dict).unwrap();
        let apk_path = tmp.path.join("real_ja_4100.apk");
        let mut blob = vec![0x5Au8; 4100];
        blob.extend_from_slice(&raw_bytes);
        fs::write(&apk_path, &blob).unwrap();

        let mut d = JaDict::new();
        assert!(d.open_file(&apk_path, 4100, raw_bytes.len() as i64));
        assert!(d.valid());
        assert!(d.is_mmapped());
        assert!(d.entry_count() > 100_000);
        assert!(d.pos_count() > 1000);
    }

    for touch in [false, true] {
        let mut eng = make_japanese(&JapanesePaths {
            dict_file: ja_dict.to_string_lossy().into_owned(),
            user_dir: tmp
                .path
                .join(if touch { "u_touch" } else { "u_pc" })
                .to_string_lossy()
                .into_owned(),
            touch,
            ..Default::default()
        });
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);
        eng.set_alternate(true);

        type_ascii(eng.as_mut(), "ita");
        assert_eq!(eng.preedit().text(), "イタ");
        let cands = eng.candidates(15);
        assert!(!cands.is_empty());
        let ita_idx = cands
            .iter()
            .position(|c| c.text == "イタ")
            .expect("イタ missing");
        let wi_idx = cands
            .iter()
            .position(|c| c.text == "ヰタ")
            .expect("ヰタ missing");
        assert!(ita_idx < wi_idx, "イタ must outrank ヰタ (touch={touch})");
        for c in &cands[..ita_idx] {
            assert!(is_katakana_text(&c.text));
            assert!(utf8_char_count(&c.text) > utf8_char_count("イタ"));
        }

        eng.key(&Key::press(K_SPACE, 0));
        assert_eq!(eng.preedit().text(), "イタ");
        assert_eq!(eng.candidates(15)[0].text, "イタ");

        eng.clear();
        type_ascii(eng.as_mut(), "konpyu");
        let konpyu = eng.candidates(10);
        assert!(konpyu.len() >= 2);
        assert_eq!(konpyu[0].text, "コンピュータ");
    }
}

#[test]
fn japanese_engine_preceding_context_activates_pos_bigram_and_store_transitions() {
    let mut b = MiniJaDictBuilder::new();
    let e_tokyo = b.add_entry("とうきょう", "東京", 5, 5, 2200);
    b.add_entry("わたし", "私", 1, 1, 2000);
    b.add_entry("は", "は", 2, 2, 1500);
    let _e_yakumae = b.add_entry("えきまえ", "役前", 1, 1, 2600);
    let e_ekimae = b.add_entry("えきまえ", "駅前", 1, 1, 3400);
    let _e_ekimai = b.add_entry("えきまえ", "液前", 1, 1, 3500);
    b.add_bigram(e_tokyo, e_ekimae, -2200);
    b.set_conn(2, 1, 1600);
    b.set_conn(2, 4, 128);
    b.add_entry("いく", "域", 1, 1, 2500);
    b.add_entry("いく", "行く", 4, 4, 3000);

    let bytes = b.build();
    let mut dict = JaDict::new();
    assert!(dict.open_buffer(bytes.clone()));
    let dict = Arc::new(dict);
    let mut lattice = JaLattice::new();
    lattice.init(Some(Arc::clone(&dict)), false);

    let tmp = TempDir::new("ja_prev_ctx");
    let mut store = JaStore::new();
    store.init(
        tmp.path.join("store").to_string_lossy().into_owned(),
        "",
        Some(&dict),
        None,
    );

    // 1. Direct JaLattice tests
    {
        assert_eq!(
            lattice
                .convert("えきまえ", Some(&store), true, PrevContext::default())
                .segments[0]
                .surface,
            "役前"
        );
        let tokyo_ctx = PrevContext {
            rid: 5,
            entry_id: e_tokyo,
            surface: "東京",
        };
        assert_eq!(
            lattice
                .convert("えきまえ", Some(&store), true, tokyo_ctx)
                .segments[0]
                .surface,
            "駅前"
        );
        assert_eq!(
            lattice.convert_n_best("えきまえ", Some(&store), true, 4, false, tokyo_ctx)[0].segments
                [0]
            .surface,
            "駅前"
        );
        assert_eq!(
            lattice.predict(
                "えきまえ",
                "ekimae",
                Some(&store),
                true,
                8,
                false,
                tokyo_ctx
            )[0]
            .text,
            "駅前"
        );

        assert_eq!(
            lattice
                .convert("いく", Some(&store), true, PrevContext::default())
                .segments[0]
                .surface,
            "域"
        );
        let ha_ctx = PrevContext {
            rid: 2,
            entry_id: u32::MAX,
            surface: "は",
        };
        assert_eq!(
            lattice.convert("いく", Some(&store), true, ha_ctx).segments[0].surface,
            "行く"
        );
        assert_eq!(
            lattice.predict("いく", "iku", Some(&store), true, 8, false, ha_ctx)[0].text,
            "行く"
        );

        store.learn_transition("独自", "液前", true, None);
        store.learn_transition("独自", "液前", true, None);
        let store_ctx = PrevContext {
            rid: 1,
            entry_id: u32::MAX,
            surface: "独自",
        };
        assert_eq!(
            lattice
                .convert("えきまえ", Some(&store), true, store_ctx)
                .segments[0]
                .surface,
            "液前"
        );
        assert_eq!(
            lattice.predict(
                "えきまえ",
                "ekimae",
                Some(&store),
                true,
                8,
                false,
                store_ctx
            )[0]
            .text,
            "液前"
        );
    }

    // 2. End-to-end JapaneseEngine
    let dict_path = tmp.path.join("ctx.dict");
    fs::write(&dict_path, &bytes).unwrap();
    let jp = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("eng_user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };
    let mut eng = make_japanese(&jp);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    type_ascii(eng.as_mut(), "ekimae");
    assert_eq!(eng.candidates(6)[0].text, "役前");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "役前");
    eng.clear();

    type_ascii(eng.as_mut(), "toukyou");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "東京");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "東京");

    type_ascii(eng.as_mut(), "ekimae");
    assert_eq!(eng.candidates(6)[0].text, "駅前");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "駅前");
    eng.key(&Key::press(K_ESCAPE, 0));

    for reset_ctx in [
        "東京。",
        "東京！",
        "東京？",
        "東京!",
        "東京?",
        "東京.",
        "東京,",
        "東京\n",
        "",
        "別の文",
    ] {
        eng.clear();
        type_ascii(eng.as_mut(), "toukyou");
        eng.key(&Key::press(K_SPACE, 0));
        eng.key(&Key::press(K_RETURN, 0));
        let _ = eng.take_commit();

        eng.set_context(reset_ctx, "", false);
        type_ascii(eng.as_mut(), "ekimae");
        eng.key(&Key::press(K_SPACE, 0));
        assert_eq!(eng.preedit().text(), "役前", "reset_ctx={reset_ctx}");
        eng.key(&Key::press(K_ESCAPE, 0));
    }

    type_ascii(eng.as_mut(), "toukyou");
    eng.key(&Key::press(K_SPACE, 0));
    eng.key(&Key::press(K_RETURN, 0));
    let _ = eng.take_commit();
    eng.clear();
    type_ascii(eng.as_mut(), "ekimae");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "役前");
    eng.key(&Key::press(K_ESCAPE, 0));

    eng.clear();
    eng.set_context("私は", "", false);
    type_ascii(eng.as_mut(), "iku");
    assert_eq!(eng.candidates(6)[0].text, "行く");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "行く");
    eng.clear();

    // 3. Numbered shortcut select(1) updates seg.entry_id for subsequent bigrams
    {
        let mut b2 = MiniJaDictBuilder::new();
        let e_alpha = b2.add_entry("かい", "貝", 1, 1, 2000);
        let e_beta = b2.add_entry("かい", "会", 1, 1, 2400);
        let _e_def = b2.add_entry("ちょう", "超", 1, 1, 2200);
        let e_alpha_next = b2.add_entry("ちょう", "鳥", 1, 1, 3200);
        let e_beta_next = b2.add_entry("ちょう", "長", 1, 1, 3200);
        b2.add_bigram(e_alpha, e_alpha_next, -2200);
        b2.add_bigram(e_beta, e_beta_next, -2200);

        let d2_path = tmp.path.join("shortcut_eid.dict");
        fs::write(&d2_path, b2.build()).unwrap();
        let mut e2 = make_japanese(&JapanesePaths {
            dict_file: d2_path.to_string_lossy().into_owned(),
            user_dir: tmp.path.join("eng_shortcut").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        });
        assert!(e2.available());
        e2.apply_settings(&Settings::default(), false);

        type_ascii(e2.as_mut(), "kai");
        e2.key(&Key::press(K_SPACE, 0));
        assert_eq!(e2.preedit().text(), "貝");
        e2.select_at(1);
        assert!(e2.composing());
        assert_eq!(e2.preedit().text(), "会");
        e2.select_at(0);
        assert_eq!(e2.preedit().text(), "貝");
        e2.select(1);
        assert!(!e2.composing());
        assert_eq!(e2.take_commit(), "会");

        type_ascii(e2.as_mut(), "chou");
        e2.key(&Key::press(K_SPACE, 0));
        assert_eq!(e2.preedit().text(), "長");
    }

    // 4. set_context refreshes live PC suggestions & touch next-word / composing candidates
    {
        eng.clear();
        eng.set_context("", "", false);
        type_ascii(eng.as_mut(), "iku");
        assert_eq!(eng.candidates(6)[0].text, "域");
        eng.set_context("私は", "", false);
        assert_eq!(eng.candidates(6)[0].text, "行く");
        eng.clear();

        eng.clear();
        eng.set_context("", "", false);
        type_ascii(eng.as_mut(), "iku");
        eng.key(&Key::press(K_TAB, 0));
        assert_eq!(eng.preedit().text(), "域");
        eng.set_context("私は", "", false);
        assert_eq!(eng.preedit().text(), "行く");
        eng.key(&Key::press(K_RETURN, 0));
        assert_eq!(eng.take_commit(), "行く");
        assert!(!eng.composing());
        eng.clear();

        let mut touch_jp = jp.clone();
        touch_jp.user_dir = tmp
            .path
            .join("eng_touch_ctx")
            .to_string_lossy()
            .into_owned();
        touch_jp.touch = true;
        let mut t_eng = make_japanese(&touch_jp);
        assert!(t_eng.available());
        t_eng.apply_settings(&Settings::default(), false);

        type_ascii(t_eng.as_mut(), "toukyou");
        let tk_idx = t_eng
            .candidates(6)
            .iter()
            .position(|c| c.text == "東京")
            .unwrap() as i32;
        t_eng.select_at(tk_idx);
        assert_eq!(t_eng.take_commit(), "東京");
        assert_eq!(t_eng.candidates(6)[0].text, "駅前");

        t_eng.set_context("別の文", "", false);
        assert!(t_eng.candidates(6).is_empty());

        type_ascii(t_eng.as_mut(), "iku");
        assert_eq!(t_eng.candidates(6)[0].text, "域");
        t_eng.set_context("私は", "", false);
        assert_eq!(t_eng.candidates(6)[0].text, "行く");
    }

    // 5. Ambiguous cost=0 trailing particles, okurigana trap, Touch Conversion refresh, scoped boundary cap
    {
        let mut b3 = MiniJaDictBuilder::new();
        let e_no_final = b3.add_entry("の", "の", 3, 3, 0);
        b3.add_entry("の", "の", 5, 5, 0);
        b3.set_conn(3, 1, 12000);
        b3.set_conn(5, 1, 400);
        b3.set_conn(3, 4, 400);
        b3.add_entry("せんす", "センス", 1, 1, 2200);
        b3.add_entry("せん", "宣", 4, 4, 2400);
        b3.add_entry("す", "す", 1, 1, 2400);
        b3.add_entry("なか", "仲", 1, 1, 2200);
        b3.add_entry("なか", "奈加", 1, 1, 2600);
        let e_naka = b3.add_entry("なか", "中", 1, 1, 3000);
        b3.add_bigram(e_no_final, e_naka, -2000);
        let e_ki = b3.add_entry("き", "き", 1, 1, 0);
        b3.add_entry("ちょう", "超", 1, 1, 2200);
        let e_tori = b3.add_entry("ちょう", "鳥", 1, 1, 3000);
        b3.add_bigram(e_ki, e_tori, -2200);
        b3.set_conn(0, 1, 640);
        b3.set_conn(0, 4, 640);
        b3.add_entry("た", "田", 1, 1, 2000);
        b3.add_entry("た", "多", 4, 4, 4000);
        b3.add_entry("あ", "亜", 3, 3, 1800);

        let d3_bytes = b3.build();
        let d3_path = tmp.path.join("particle_disambig.dict");
        fs::write(&d3_path, &d3_bytes).unwrap();
        let jp3 = JapanesePaths {
            dict_file: d3_path.to_string_lossy().into_owned(),
            user_dir: tmp.path.join("eng_particle").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mut e3 = make_japanese(&jp3);
        assert!(e3.available());
        e3.apply_settings(&Settings::default(), false);

        e3.set_context("ユーモアの", "", false);
        type_ascii(e3.as_mut(), "sensu");
        e3.key(&Key::press(K_SPACE, 0));
        assert_eq!(e3.preedit().text(), "センス");
        e3.clear();

        e3.set_context("ユーモアの", "", false);
        type_ascii(e3.as_mut(), "naka");
        e3.key(&Key::press(K_SPACE, 0));
        assert_eq!(e3.preedit().text(), "中");
        e3.clear();

        e3.set_context("き", "", false);
        type_ascii(e3.as_mut(), "chou");
        e3.key(&Key::press(K_SPACE, 0));
        assert_eq!(e3.preedit().text(), "鳥");
        e3.key(&Key::press(K_ESCAPE, 0));
        e3.key(&Key::press(K_ESCAPE, 0));
        e3.set_context("好き", "", false);
        type_ascii(e3.as_mut(), "chou");
        e3.key(&Key::press(K_SPACE, 0));
        assert_eq!(e3.preedit().text(), "超");
        e3.clear();

        type_ascii(e3.as_mut(), "ki");
        e3.key(&Key::press(K_SPACE, 0));
        e3.key(&Key::press(K_RETURN, 0));
        assert_eq!(e3.take_commit(), "き");
        e3.set_context("好き", "", false);
        type_ascii(e3.as_mut(), "chou");
        e3.key(&Key::press(K_SPACE, 0));
        assert_eq!(e3.preedit().text(), "超");
        e3.clear();

        let mut touch_jp3 = jp3;
        touch_jp3.user_dir = tmp
            .path
            .join("eng_touch_conv")
            .to_string_lossy()
            .into_owned();
        touch_jp3.touch = true;
        let mut t3 = make_japanese(&touch_jp3);
        assert!(t3.available());
        t3.apply_settings(&Settings::default(), false);

        t3.set_context("", "", false);
        type_ascii(t3.as_mut(), "naka");
        t3.key(&Key::press(K_SPACE, 0));
        let before_list = t3.candidates(6);
        assert_eq!(before_list[0].text, "仲");
        assert_eq!(before_list[1].text, "奈加");

        t3.set_context("ユーモアの", "", false);
        let after_list = t3.candidates(6);
        assert_eq!(after_list[0].text, "仲");
        assert_eq!(after_list[1].text, "中");
        t3.select_at(1);
        assert_eq!(t3.take_commit(), after_list[1].text);

        t3.clear();
        t3.set_context("", "", false);
        type_ascii(t3.as_mut(), "naka");
        t3.key(&Key::press(K_SPACE, 0));
        t3.set_context("ユーモアの", "", false);
        let after_list2 = t3.candidates(6);
        t3.select_at(0);
        assert_eq!(t3.take_commit(), after_list2[0].text);

        let mut d3 = JaDict::new();
        assert!(d3.open_buffer(d3_bytes));
        let mut lat3 = JaLattice::new();
        lat3.init(Some(Arc::new(d3)), false);

        let prev3 = PrevContext {
            rid: 3,
            entry_id: u32::MAX,
            surface: "",
        };
        assert_eq!(
            lat3.convert("た", None, false, prev3).segments[0].surface,
            "田"
        );
        let capped =
            lat3.segment_candidates("た", "ta", 3, 0, None, false, 10, false, u32::MAX, "", true);
        assert_eq!(capped[0].text, "田");
        let uncapped = lat3.segment_candidates(
            "た",
            "ta",
            3,
            0,
            None,
            false,
            10,
            false,
            u32::MAX,
            "",
            false,
        );
        assert_eq!(uncapped[0].text, "多");

        let mut segs = vec![BunsetsuSegment {
            start_char: 0,
            end_char: 2,
            reading: "あた".to_owned(),
            surface: "あた".to_owned(),
            lid: 3,
            rid: 3,
            ..Default::default()
        }];
        assert!(lat3.resize_segment(&mut segs, 0, -1, "あた", None, false, false));
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].surface, "亜");
        assert_eq!(segs[1].surface, "多");
    }
}

#[test]
fn japanese_engine_pc_chinese_aligned_numbering_digits_paging_arrows_and_conversion_popup() {
    const K_KP0: u32 = 0xffb0;
    const K_KP1: u32 = 0xffb1;
    const K_KP2: u32 = 0xffb2;
    const K_KP6: u32 = 0xffb6;
    const K_KP_PAGE_UP: u32 = 0xff9a;
    const K_KP_PAGE_DOWN: u32 = 0xff9b;
    const K_EISU_TOGGLE: u32 = 0xff30;

    let mut b = MiniJaDictBuilder::new();
    let kan_words = [
        "感", "観", "間", "館", "官", "管", "巻", "缶", "漢", "幹", "刊", "環",
    ];
    for (i, &w) in kan_words.iter().enumerate() {
        b.add_entry("かん", w, 1, 1, 2200 + i as i16 * 50);
        let mut sfx = String::new();
        append_utf8(0x3042 + i as u32, &mut sfx);
        b.add_entry(
            &format!("かん{sfx}"),
            &format!("感{i}"),
            1,
            1,
            2600 + i as i16 * 40,
        );
    }
    b.add_entry("らーめん", "ラーメン", 1, 1, 2200);
    b.add_entry("こーひー", "コーヒー", 1, 1, 2200);
    b.add_entry("わたし", "私", 1, 1, 2400);
    b.add_entry("わたし", "渡し", 1, 1, 2800);
    b.add_entry("は", "は", 2, 2, 1200);
    b.add_entry("がくせい", "学生", 1, 1, 2400);
    b.add_entry("がくせい", "学制", 1, 1, 2800);
    b.add_entry("です", "です", 3, 3, 1500);
    b.add_entry("かっこ", "括弧", 1, 1, 3000);
    b.add_symbol("かっこ", "「」", "鉤括弧", 0, -1);

    let tmp = TempDir::new("pc_zh_align");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, b.build()).unwrap();
    let mut eng = make_japanese(&JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    // 1. Precomposition digits pass through
    type_ascii(eng.as_mut(), "2026");
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "2026");
    for k in [K_KP2, K_KP0, K_KP2, K_KP6] {
        eng.key(&Key::press(k, 0));
    }
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "2026");

    // 2. Raw Composition inserts digits literally (no labels); Prediction (Tab) enables 1..6 hotkeys
    type_ascii(eng.as_mut(), "kann");
    assert!(eng.composing());
    assert_eq!(eng.preedit().text(), "かん");
    assert_eq!(eng.highlighted(), 0);
    let all_kan = eng.candidates(100);
    assert!(all_kan.len() >= 12);
    {
        let p = eng.page();
        assert_eq!(p.items.len(), 6);
        assert!(p.labels.is_empty());
        assert_eq!(p.cursor, 0);
        assert!(!p.has_prev);
        assert!(p.has_next);
        assert_eq!(p.items[0].text, all_kan[0].text);
        assert_eq!(p.items[5].text, all_kan[5].text);
    }
    // Digit in raw Composition inserts into preedit rather than selecting a candidate
    assert!(eng.key(&Key::press(b'2' as u32, 0)));
    assert!(eng.composing());
    assert_eq!(eng.preedit().text(), "かん2");
    assert!(eng.take_commit().is_empty());
    eng.key(&Key::press(K_BACK_SPACE, 0));
    assert_eq!(eng.preedit().text(), "かん");

    // Entering Prediction via Tab shows numbered labels 1..6 and enables digit hotkeys
    eng.key(&Key::press(K_TAB, 0));
    {
        let p = eng.page();
        assert_eq!(p.items.len(), 6);
        assert_eq!(p.labels.len(), 6);
        assert_eq!(p.cursor, 0);
        assert_eq!(p.labels[0], "1. ");
        assert_eq!(p.labels[5], "6. ");
    }

    assert!(eng.key(&Key::press(b'8' as u32, 0)));
    assert!(eng.composing());
    assert!(eng.take_commit().is_empty());

    assert!(eng.key(&Key::press(b'2' as u32, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), all_kan[1].text);

    type_ascii(eng.as_mut(), "kann");
    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.key(&Key::press(K_KP1, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), all_kan[0].text);

    // 3. pageSize == 10 labels 10th slot "0. " in Prediction
    {
        let s10 = Settings {
            page_size: 10,
            ..Settings::default()
        };
        eng.apply_settings(&s10, false);
        type_ascii(eng.as_mut(), "kann");
        eng.key(&Key::press(K_TAB, 0));
        let p10 = eng.page();
        assert_eq!(p10.items.len(), 10);
        assert_eq!(p10.labels[8], "9. ");
        assert_eq!(p10.labels[9], "0. ");
        assert_eq!(p10.items[9].text, all_kan[9].text);
        assert!(eng.key(&Key::press(b'0' as u32, 0)));
        assert_eq!(eng.take_commit(), all_kan[9].text);

        type_ascii(eng.as_mut(), "kann");
        eng.key(&Key::press(K_TAB, 0));
        assert!(eng.key(&Key::press(K_KP0, 0)));
        assert_eq!(eng.take_commit(), all_kan[9].text);

        let s6 = Settings {
            page_size: 6,
            ..Settings::default()
        };
        eng.apply_settings(&s6, false);
    }

    // 4. Page_Down / Page_Up / change_page enter Prediction paging with digit hotkeys
    type_ascii(eng.as_mut(), "kann");
    eng.key(&Key::press(K_PAGE_DOWN, 0));
    let p2 = eng.page();
    assert_eq!(p2.items.len(), 6);
    assert_eq!(p2.labels.len(), 6);
    assert!(p2.has_prev);
    assert_eq!(p2.cursor, 0);
    assert_eq!(p2.items[0].text, all_kan[6].text);
    assert!(eng.key(&Key::press(b'1' as u32, 0)));
    assert_eq!(eng.take_commit(), all_kan[6].text);

    type_ascii(eng.as_mut(), "kann");
    eng.key(&Key::press(K_KP_PAGE_DOWN, 0));
    assert_eq!(eng.page().items[0].text, all_kan[6].text);
    eng.key(&Key::press(K_KP_PAGE_UP, 0));
    assert_eq!(eng.page().items[0].text, all_kan[0].text);
    eng.change_page(true);
    assert_eq!(eng.page().items[0].text, all_kan[6].text);
    eng.key(&Key::press(K_ESCAPE, 0));
    assert_eq!(eng.preedit().text(), "かん");
    type_ascii(eng.as_mut(), "a");
    assert!(!eng.page().has_prev);
    assert_eq!(eng.page().cursor, 0);
    eng.clear();

    // 5. '-' is never hijacked in Composition; Tab + digit selects prediction
    type_ascii(eng.as_mut(), "ra-men");
    assert_eq!(eng.preedit().text(), "らーめn");
    assert_eq!(eng.page().items[0].text, "ラーメン");
    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.key(&Key::press(b'1' as u32, 0)));
    assert_eq!(eng.take_commit(), "ラーメン");

    type_ascii(eng.as_mut(), "ko-hi-");
    assert_eq!(eng.preedit().text(), "こーひー");
    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.key(&Key::press(b'1' as u32, 0)));
    assert_eq!(eng.take_commit(), "コーヒー");

    // 6. Down/Up/Tab in Composition & Prediction
    type_ascii(eng.as_mut(), "kann");
    eng.key(&Key::press(K_DOWN, 0));
    assert_eq!(eng.page().cursor, 1);
    assert_eq!(eng.preedit().text(), "観");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "観");

    type_ascii(eng.as_mut(), "kann");
    let total_kan = eng.candidates(100).len();
    eng.key(&Key::press(K_UP, 0));
    assert_eq!(eng.highlighted(), total_kan as i32 - 1);
    eng.key(&Key::press(K_ESCAPE, 0));
    assert_eq!(eng.page().cursor, 0);
    assert_eq!(eng.preedit().text(), "かん");
    eng.key(&Key::press(K_TAB, 0));
    assert_eq!(eng.page().cursor, 0);
    assert_eq!(eng.preedit().text(), "感");
    assert!(eng.key(&Key::press(b'9' as u32, 0)));
    assert!(eng.composing());
    assert_eq!(eng.preedit().text(), "感");
    eng.key(&Key::press(b'2' as u32, 0));
    assert_eq!(eng.take_commit(), "観");

    // 7. Conversion numbering & multi-segment edit
    type_ascii(eng.as_mut(), "kann");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "感");
    assert_eq!(eng.page().cursor, 0);
    assert_eq!(eng.page().labels[0], "1. ");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "観");
    assert_eq!(eng.page().cursor, 1);
    assert!(eng.key(&Key::press(b'9' as u32, 0)));
    assert!(eng.composing());
    assert!(eng.key(&Key::press(b'3' as u32, 0)));
    assert_eq!(eng.take_commit(), "間");

    type_ascii(eng.as_mut(), "watashihagakuseidesu");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().segments.len(), 2);
    eng.key(&Key::press(K_RIGHT, 0));
    assert!(eng.preedit().segments[1].highlight);
    let seg1_page = eng.page();
    let seg1_alt = seg1_page.items[1].text.clone();
    assert!(eng.key(&Key::press(b'2' as u32, 0)));
    assert!(eng.composing());
    assert_eq!(eng.preedit().segments[1].text, seg1_alt);
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), format!("私は{seg1_alt}"));

    // 8. HalfAlnum passes digits literally
    eng.key(&Key::press(K_EISU_TOGGLE, 0));
    type_ascii(eng.as_mut(), "abc123");
    assert_eq!(eng.preedit().text(), "abc123");
    assert!(eng.page().labels.is_empty());
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "abc123");
    eng.key(&Key::press(K_EISU_TOGGLE, 0));

    // 9. Shift-capitalized Latin runs preserve digits
    eng.key(&Key::press(b'W' as u32, modifier::SHIFT));
    type_ascii(eng.as_mut(), "indows");
    assert_eq!(eng.preedit().text(), "Windows");
    assert!(eng.page().labels.is_empty());
    eng.key(&Key::press(b'1' as u32, 0));
    eng.key(&Key::press(b'1' as u32, 0));
    assert_eq!(eng.preedit().text(), "Windows11");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "Windows11");

    eng.key(&Key::press(b'A' as u32, modifier::SHIFT));
    type_ascii(eng.as_mut(), "bc1");
    assert_eq!(eng.preedit().text(), "Abc1");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "Abc1");

    eng.key(&Key::press(b'M' as u32, modifier::SHIFT));
    eng.key(&Key::press(b'P' as u32, modifier::SHIFT));
    eng.key(&Key::press(b'3' as u32, 0));
    assert_eq!(eng.preedit().text(), "MP3");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "MP3");

    // 10. PC bracket-pair ("「」") keeps cursor=0 so Ctrl+Backspace deletes whole pair
    {
        type_ascii(eng.as_mut(), "kakko");
        eng.key(&Key::press(K_TAB, 0));
        let cp = eng.page();
        let br_idx = cp.items.iter().position(|c| c.text == "「」").unwrap();
        assert!(eng.key(&Key::press(b'1' as u32 + br_idx as u32, 0)));
        assert_eq!(eng.take_commit(), "「」");
        assert_eq!(eng.take_edit().cursor, 0);
        eng.set_context("「」", "", false);
        assert!(eng.key(&Key::press(K_BACK_SPACE, modifier::CTRL)));
        let ed1 = eng.take_edit();
        assert_eq!(ed1.delete_before, 2);
        assert_eq!(ed1.delete_after, 0);
        eng.clear();

        type_ascii(eng.as_mut(), "kakko");
        eng.key(&Key::press(K_SPACE, 0));
        let mut br_idx = None;
        for _ in 0..3 {
            let cvp = eng.page();
            if let Some(i) = cvp.items.iter().position(|c| c.text == "「」") {
                br_idx = Some(i);
                break;
            }
            if cvp.has_next {
                eng.change_page(true);
            }
        }
        let br_idx = br_idx.expect("bracket pair missing in conversion");
        assert!(eng.key(&Key::press(b'1' as u32 + br_idx as u32, 0)));
        assert!(!eng.composing());
        assert_eq!(eng.take_commit(), "「」");
        assert_eq!(eng.take_edit().cursor, 0);
        eng.set_context("「」", "", false);
        assert!(eng.key(&Key::press(K_BACK_SPACE, modifier::CTRL)));
        let ed2 = eng.take_edit();
        assert_eq!(ed2.delete_before, 2);
        assert_eq!(ed2.delete_after, 0);
        eng.clear();
    }

    // 11. Hidden-window digit fallback resets undoSnapshot_
    type_ascii(eng.as_mut(), "kann");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "kann");
    assert!(eng.page().is_empty());
    assert!(eng.key(&Key::press(b'2' as u32, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "kann2");
    assert!(!eng.undo());
}

// --- 6. Core + JapaneseEngine integration test (Alt+`, Katakana icon, HalfWidthSpace, ExpandedGrid, trim) ---

#[test]
fn core_integration_with_japanese_engine_alt_grave_katakana_expanded_and_trim() {
    let tmp = TempDir::new("core_ja_int");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();
    let dict_str = dict_path.to_string_lossy().into_owned();
    let user_str = tmp.path.join("user").to_string_lossy().into_owned();

    let settings = Settings {
        half_width_space: Some(true),
        ..Settings::default()
    };

    let mut core = Core::new(
        Box::new(move |lang| {
            if lang == Lang::Japanese {
                Some(make_japanese(&JapanesePaths {
                    dict_file: dict_str.clone(),
                    user_dir: user_str.clone(),
                    touch: false,
                    ..Default::default()
                }) as Box<dyn Engine>)
            } else {
                None
            }
        }),
        settings,
        sebtype_core::default_clock(),
    );

    core.select_language(Lang::Japanese);
    assert_eq!(core.icon(), "hira");

    // Alt+` toggles Hiragana <-> Katakana via Core
    assert!(core.key(&Key::press(b'`' as u32, modifier::ALT)));
    assert_eq!(core.icon(), "kata");
    assert!(core.alternate());

    // Type "nihongo" in Katakana mode through Core -> preedit is "ニホンゴ", Space converts to "ニホンゴ"
    for b in "nihongo".bytes() {
        assert!(core.key(&Key::press(b as u32, 0)));
    }
    assert_eq!(core.preedit().text(), "ニホンゴ");
    assert!(core.key(&Key::press(K_SPACE, 0)));
    assert_eq!(core.preedit().text(), "ニホンゴ");

    // Expanded selection commits cleanly on single-segment conversion
    core.select_expanded_candidate(0);
    assert_eq!(core.take_commit(), "ニホンゴ");

    // HalfWidthSpace setting applied by Core -> Space in Precomposition emits " "
    assert!(core.key(&Key::press(K_SPACE, 0)));
    assert_eq!(core.take_commit(), " ");

    // Alt+` back to Hiragana + trim() runs cleanly
    assert!(core.key(&Key::press(b'`' as u32, modifier::ALT)));
    assert_eq!(core.icon(), "hira");
    core.trim();
}

#[test]
fn romaji_alnum_display_skips_multikana_continuation_atoms() {
    let make_kya = || {
        let mut table = RomajiTable::new();
        table.load_builtin(false);
        let mut buf = RomajiBuffer::new();
        buf.init(Arc::new(table), false);
        for ch in "kya".chars() {
            buf.insert_char(ch as u32, false);
        }
        buf
    };

    // (d) Intact "kya" renders "kya" / "ｋｙａ".
    let mut buf = make_kya();
    assert_eq!(buf.reading(true), "きゃ");
    assert_eq!(buf.raw_ascii(), "kya");
    assert_eq!(buf.raw_slice(0, 2), "kya");
    assert_eq!(buf.display_text().0, "きゃ");
    buf.set_mode(sebtype_japanese::InputMode::HalfAlnum);
    assert_eq!(buf.display_text().0, "kya");
    buf.set_mode(sebtype_japanese::InputMode::FullAlnum);
    assert_eq!(buf.display_text().0, "ｋｙａ");
    let snap = buf.snapshot();
    assert_eq!(snap.atoms.len(), 2);
    assert!(!snap.atoms[0].continuation);
    assert!(snap.atoms[1].continuation);

    // (a) Backspace deleting 'き' from "きゃ" clears continuation on 'ゃ' so HalfAlnum displays "ゃ".
    let mut buf = make_kya();
    buf.move_cursor_left();
    assert!(buf.backspace());
    assert_eq!(buf.reading(true), "ゃ");
    assert_eq!(buf.raw_ascii(), "ゃ");
    assert_eq!(buf.raw_slice(0, 1), "ゃ");
    assert!(!buf.snapshot().atoms[0].continuation);
    buf.set_mode(sebtype_japanese::InputMode::HalfAlnum);
    assert_eq!(buf.display_text().0, "ゃ");

    // (b) Deleting 'ゃ' from "きゃ" (via backspace or del) clears raw on 'き' so HalfAlnum displays "き".
    let mut buf = make_kya();
    assert!(buf.backspace());
    assert_eq!(buf.reading(true), "き");
    assert_eq!(buf.raw_ascii(), "き");
    assert_eq!(buf.raw_slice(0, 1), "き");
    buf.set_mode(sebtype_japanese::InputMode::HalfAlnum);
    assert_eq!(buf.display_text().0, "き");
    let mut buf_del = make_kya();
    buf_del.move_cursor_left();
    assert!(buf_del.del());
    assert_eq!(buf_del.reading(true), "き");
    assert_eq!(buf_del.raw_ascii(), "き");
    buf_del.set_mode(sebtype_japanese::InputMode::HalfAlnum);
    assert_eq!(buf_del.display_text().0, "き");

    // (c) Inserting between 'き' and 'ゃ' detaches the continuation and clears lead raw.
    let mut buf = make_kya();
    buf.move_cursor_left();
    buf.insert_char(b'a' as u32, false);
    assert_eq!(buf.reading(true), "きあゃ");
    assert_eq!(buf.raw_ascii(), "きaゃ");
    assert!(!buf.snapshot().atoms[2].continuation);
    buf.set_mode(sebtype_japanese::InputMode::HalfAlnum);
    assert_eq!(buf.display_text().0, "きaゃ");

    // Prefix split and orphaned continuation defensive fallback in display_text() / raw_ascii().
    let mut buf = make_kya();
    buf.drop_prefix_atoms(1);
    assert!(!buf.snapshot().atoms[0].continuation);
    assert_eq!(buf.raw_ascii(), "ゃ");
    buf.set_mode(sebtype_japanese::InputMode::HalfAlnum);
    assert_eq!(buf.display_text().0, "ゃ");

    let mut orphan = make_kya();
    let mut bad_snap = orphan.snapshot();
    bad_snap.atoms.remove(0);
    bad_snap.cursor = 0;
    orphan.restore(&bad_snap);
    assert_eq!(orphan.raw_ascii(), "ゃ");
    assert_eq!(orphan.raw_slice(0, 1), "ゃ");
    orphan.set_mode(sebtype_japanese::InputMode::HalfAlnum);
    assert_eq!(orphan.display_text().0, "ゃ");
}

#[test]
fn japanese_engine_kya_edit_f9_f10_and_flush_preserve_text() {
    let tmp = TempDir::new("ja_kya_edit_flush");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();
    let mut eng = make_japanese(&JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    // Intact "kya": F9 -> "ｋｙａ", F10 -> "kya", flush_input -> "kya".
    type_ascii(eng.as_mut(), "kya");
    eng.key(&Key::press(K_F9, 0));
    assert_eq!(eng.preedit().text(), "ｋｙａ");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "kya");
    eng.flush_input();
    assert_eq!(eng.take_commit(), "kya");

    // Delete 'ゃ' from "きゃ": F9, F10, flush(), and flush_input() preserve "き".
    type_ascii(eng.as_mut(), "kya");
    eng.key(&Key::press(K_BACK_SPACE, 0));
    eng.key(&Key::press(K_F9, 0));
    assert_eq!(eng.preedit().text(), "き");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "き");
    eng.flush();
    assert_eq!(eng.take_commit(), "き");

    type_ascii(eng.as_mut(), "kya");
    eng.key(&Key::press(K_BACK_SPACE, 0));
    eng.flush_input();
    assert_eq!(eng.take_commit(), "き");

    // Delete 'き' from "きゃ": F9, F10, flush(), and flush_input() preserve "ゃ".
    type_ascii(eng.as_mut(), "kya");
    eng.key(&Key::press(K_LEFT, 0));
    eng.key(&Key::press(K_BACK_SPACE, 0));
    eng.key(&Key::press(K_F9, 0));
    assert_eq!(eng.preedit().text(), "ゃ");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "ゃ");
    eng.flush();
    assert_eq!(eng.take_commit(), "ゃ");

    type_ascii(eng.as_mut(), "kya");
    eng.key(&Key::press(K_LEFT, 0));
    eng.key(&Key::press(K_BACK_SPACE, 0));
    eng.flush_input();
    assert_eq!(eng.take_commit(), "ゃ");

    // Insert 'a' between 'き' and 'ゃ': F9, F10, and flush_input() preserve text.
    type_ascii(eng.as_mut(), "kya");
    eng.key(&Key::press(K_LEFT, 0));
    type_ascii(eng.as_mut(), "a");
    eng.key(&Key::press(K_F9, 0));
    assert_eq!(eng.preedit().text(), "きａゃ");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "きaゃ");
    eng.flush_input();
    assert_eq!(eng.take_commit(), "きaゃ");
}

#[test]
fn ja_store_same_second_learn_seq_and_newer_synced_wins() {
    let tmp = TempDir::new("ja_learn_seq");
    let udir = tmp.path.join("user");
    let sync_dir = udir.join("ja_learned");
    fs::create_dir_all(&sync_dir).unwrap();
    let ts = 1_750_000_000i64;
    let mut dict = JaDict::new();
    assert!(dict.open_buffer(build_standard_fixture()));

    let mut store = JaStore::new();
    store.init(
        udir.to_string_lossy().into_owned(),
        "",
        Some(&dict),
        Some(Arc::new(move || ts)),
    );

    // Same-second picks: newer pick ("帰社") ranks ahead of earlier pick ("記者").
    store.learn("きしゃ", "記者", true, None);
    store.learn("きしゃ", "帰社", true, None);
    let exact = store.lookup_exact("きしゃ");
    assert_eq!(exact[0].surface, "帰社");
    assert_eq!(exact[1].surface, "記者");
    assert!(exact[0].seq > exact[1].seq);

    let pref = store.lookup_prefix("きし", 5, false);
    assert_eq!(pref[0].surface, "帰社");
    assert_eq!(pref[1].surface, "記者");

    // Re-learning the earlier pick in the same second gives it a higher seq and puts it first.
    store.learn("きしゃ", "記者", true, None);
    store.learn("きしゃ", "記者", true, None);
    store.learn("きしゃ", "記者", true, None);
    assert_eq!(store.lookup_exact("きしゃ")[0].surface, "記者");
    assert_eq!(store.lookup_prefix("きし", 5, false)[0].surface, "記者");

    // In-process reload preserves same-second seq ordering for unchanged local entries.
    store.reload();
    let exact = store.lookup_exact("きしゃ");
    assert_eq!(exact[0].surface, "記者");
    assert_eq!(exact[1].surface, "帰社");
    assert!(exact[0].seq > exact[1].seq);
    let pref = store.lookup_prefix("きし", 5, false);
    assert_eq!(pref[0].surface, "記者");
    assert_eq!(pref[1].surface, "帰社");

    // Strictly newer cross-device pick (seq == 0, commits == 1) wins over older local entry.
    store.save();
    fs::write(
        sync_dir.join("phone.tsv"),
        format!("# SebType ja_learned 1\nきしゃ\t汽車\t1\t{}\t0\n", ts + 1),
    )
    .unwrap();
    let mut reloaded = JaStore::new();
    reloaded.init(
        udir.to_string_lossy().into_owned(),
        "",
        Some(&dict),
        Some(Arc::new(move || ts + 5)),
    );
    let exact = reloaded.lookup_exact("きしゃ");
    assert_eq!(exact[0].surface, "汽車");
    assert_eq!(exact[0].seq, 0);
}

#[test]
fn ja_lattice_full_span_learned_prefers_recency_over_commits_and_same_second_seq() {
    let tmp = TempDir::new("ja_lattice_learned_recency");
    let udir = tmp.path.join("user");
    let sync_dir = udir.join("ja_learned");
    fs::create_dir_all(&sync_dir).unwrap();
    let ts = 1_750_000_000i64;
    let mut dict = JaDict::new();
    assert!(dict.open_buffer(build_standard_fixture()));
    let dict_arc = Arc::new(dict);

    let mut lattice = JaLattice::new();
    lattice.init(Some(dict_arc.clone()), false);

    // (a) Same-second local picks: second pick beats first pick in convert().
    let mut store = JaStore::new();
    store.init(
        udir.to_string_lossy().into_owned(),
        "",
        Some(&dict_arc),
        Some(Arc::new(move || ts)),
    );
    store.learn("きしゃ", "記者", true, None);
    store.learn("きしゃ", "帰社", true, None);
    let res = lattice.convert("きしゃ", Some(&store), true, PrevContext::default());
    let text: String = res.segments.iter().map(|s| s.surface.as_str()).collect();
    assert_eq!(text, "帰社");

    // (b) Synced phone pick at t+1 (commits=1) beats local pick with 3 commits at earlier t.
    store.learn("きしゃ", "記者", true, None);
    store.learn("きしゃ", "記者", true, None);
    store.learn("きしゃ", "記者", true, None);
    store.save();
    fs::write(
        sync_dir.join("phone.tsv"),
        format!("# SebType ja_learned 1\nきしゃ\t汽車\t1\t{}\t0\n", ts + 1),
    )
    .unwrap();
    let mut reloaded = JaStore::new();
    reloaded.init(
        udir.to_string_lossy().into_owned(),
        "",
        Some(&dict_arc),
        Some(Arc::new(move || ts + 5)),
    );
    let res = lattice.convert("きしゃ", Some(&reloaded), true, PrevContext::default());
    let text: String = res.segments.iter().map(|s| s.surface.as_str()).collect();
    assert_eq!(text, "汽車");
}

#[test]
fn ja_lattice_full_span_recency_uncapped_past_32() {
    let tmp = TempDir::new("ja_lattice_uncapped_rank");
    let ts = 1_750_000_000i64;
    let mut dict = JaDict::new();
    assert!(dict.open_buffer(build_standard_fixture()));
    let dict_arc = Arc::new(dict);

    let mut lattice = JaLattice::new();
    lattice.init(Some(dict_arc.clone()), false);

    // (a) 40 learned surfaces in the same second: decode_n_best preserves full lookup_exact order past rank 32.
    let learned_dir = tmp.path.join("learned");
    fs::create_dir_all(&learned_dir).unwrap();
    let mut store = JaStore::new();
    store.init(
        learned_dir.to_string_lossy().into_owned(),
        "",
        Some(&dict_arc),
        Some(Arc::new(move || ts)),
    );
    for i in 0..40 {
        store.learn("きしゃ", &format!("学{i:02}"), true, None);
    }
    let expected_learned: Vec<String> = store
        .lookup_exact("きしゃ")
        .into_iter()
        .filter(|m| m.learned && !m.my_word)
        .map(|m| m.surface)
        .collect();
    assert_eq!(expected_learned.len(), 40);
    assert_eq!(expected_learned[0], "学39");
    assert_eq!(expected_learned[39], "学00");
    let got_learned: Vec<String> = lattice
        .decode_n_best("きしゃ", Some(&store), true, 40, 0, 0, u32::MAX, "")
        .into_iter()
        .take(40)
        .map(|c| c.text)
        .collect();
    assert_eq!(got_learned, expected_learned);

    // (b) 40 My words for the same reading: decode_n_best preserves full lookup_exact order past rank 32.
    let mw_dir = tmp.path.join("my_words");
    fs::create_dir_all(&mw_dir).unwrap();
    let mut mw_tsv = String::new();
    for i in (0..40).rev() {
        mw_tsv.push_str(&format!("きしゃ\t語{i:02}\t名詞\n"));
    }
    fs::write(mw_dir.join("ja_my_words.tsv"), mw_tsv).unwrap();
    let mut mw_store = JaStore::new();
    mw_store.init(
        mw_dir.to_string_lossy().into_owned(),
        "",
        Some(&dict_arc),
        Some(Arc::new(move || ts)),
    );
    let expected_mw: Vec<String> = mw_store
        .lookup_exact("きしゃ")
        .into_iter()
        .filter(|m| m.my_word)
        .map(|m| m.surface)
        .collect();
    assert_eq!(expected_mw.len(), 40);
    let got_mw: Vec<String> = lattice
        .decode_n_best("きしゃ", Some(&mw_store), true, 40, 0, 0, u32::MAX, "")
        .into_iter()
        .take(40)
        .map(|c| c.text)
        .collect();
    assert_eq!(got_mw, expected_mw);
}

// --- Wave 1 P0/P1 Regression Tests ---

#[test]
fn japanese_engine_pc_composition_digits_preserve_dates_times_decimals_counters_and_brackets() {
    let ja_dict = repo_ja_dict();
    assert!(
        ja_dict.exists(),
        "data/japanese/ja.dict missing at {}",
        ja_dict.display()
    );
    let tmp = TempDir::new("ja_pc_comp_digits");
    let mut eng = make_japanese(&JapanesePaths {
        dict_file: ja_dict.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    let mut type_and_commit = |input: &str| -> String {
        eng.clear();
        let mut out = String::new();
        for b in input.bytes() {
            let shift = b.is_ascii_uppercase()
                || matches!(
                    b,
                    b':' | b'+' | b'(' | b')' | b'!' | b'?' | b'<' | b'>' | b'"' | b'~'
                );
            eng.key(&Key::press(
                b as u32,
                if shift { modifier::SHIFT } else { 0 },
            ));
            out.push_str(&eng.take_commit());
        }
        if eng.composing() {
            eng.key(&Key::press(K_RETURN, 0));
            out.push_str(&eng.take_commit());
        }
        out
    };

    let digits_only = |s: &str| -> String { s.chars().filter(|c| c.is_ascii_digit()).collect() };

    for (input, expected_digits) in [
        ("10:30", "1030"),
        ("3.14", "314"),
        ("1,000", "1000"),
        ("2026/12/31", "20261231"),
        ("2026-12-31", "20261231"),
        ("1+2=3", "123"),
        ("1gatsu1nichi", "11"),
        ("dai1kai", "1"),
        ("(2026)", "2026"),
        ("[2026]", "2026"),
    ] {
        let committed = type_and_commit(input);
        assert_eq!(
            digits_only(&committed),
            expected_digits,
            "digits corrupted for input {input:?}: committed={committed:?}"
        );
    }

    assert_eq!(type_and_commit("[2026]"), "「2026」");
    assert_eq!(type_and_commit("dai1kai"), "だい1かい");
    assert_eq!(type_and_commit("1gatsu1nichi"), "1がつ1にち");

    // Digit hotkeys still work once candidate selection is explicitly opened (Prediction / Conversion).
    eng.clear();
    type_ascii(eng.as_mut(), "nihongo");
    assert!(eng.page().labels.is_empty());
    eng.key(&Key::press(K_TAB, 0));
    assert!(!eng.page().labels.is_empty());
    let pred_first = eng.page().items[0].text.clone();
    assert!(eng.key(&Key::press(b'1' as u32, 0)));
    assert_eq!(eng.take_commit(), pred_first);

    type_ascii(eng.as_mut(), "nihongo");
    eng.key(&Key::press(K_SPACE, 0));
    assert!(!eng.page().labels.is_empty());
    let conv_first = eng.page().items[0].text.clone();
    assert!(eng.key(&Key::press(b'1' as u32, 0)));
    assert_eq!(eng.take_commit(), conv_first);
}

#[test]
fn japanese_engine_pc_non_text_fields_bypass_composition_and_never_learn() {
    let ja_dict = repo_ja_dict();
    assert!(
        ja_dict.exists(),
        "data/japanese/ja.dict missing at {}",
        ja_dict.display()
    );
    let tmp = TempDir::new("ja_pc_field_guard");
    let user_dir = tmp.path.join("user");
    let mut eng = make_japanese(&JapanesePaths {
        dict_file: ja_dict.to_string_lossy().into_owned(),
        user_dir: user_dir.to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), true);

    for (field, sample) in [
        (Field::Phone, "090-1234-5678"),
        (Field::Number, "3.14-2026"),
        (Field::Password, "s3cr3t-pass!"),
        (Field::Plain, "user-name@example.com"),
    ] {
        // Active composition in Text is cleared when switching into a guarded field.
        eng.set_field(Field::Text);
        type_ascii(eng.as_mut(), "nihongo");
        assert!(eng.composing());

        eng.set_field(field);
        assert!(!eng.composing());
        assert!(eng.preedit().text().is_empty());

        for b in sample.bytes() {
            assert!(
                !eng.key(&Key::press(b as u32, 0)),
                "desktop key {:?} must bypass IME in {:?}",
                b as char,
                field
            );
        }
        assert!(!eng.key(&Key::press(K_RETURN, 0)));
        assert!(!eng.composing());
        assert!(eng.take_commit().is_empty());
        assert!(eng.preedit().text().is_empty());
        assert!(eng.candidates(10).is_empty());

        // Direct learn() calls in guarded fields are also ignored.
        eng.learn("ー", "ー");
    }

    eng.save();
    assert!(
        !user_dir.join("ja_learned.tsv").exists(),
        "guarded fields must never write ja_learned.tsv"
    );
    assert!(
        !user_dir.join("ja_learned.wal").exists(),
        "guarded fields must never write ja_learned.wal"
    );
    assert!(
        !user_dir.join("ja_bigrams.tsv").exists(),
        "guarded fields must never write ja_bigrams.tsv"
    );

    // Returning to Field::Text restores normal composition.
    eng.set_field(Field::Text);
    type_ascii(eng.as_mut(), "nihongo");
    assert!(eng.composing());
    assert_eq!(eng.preedit().text(), "にほんご");
}

#[test]
fn ja_store_remove_learned_prunes_bigrams_and_ctrl_delete_works_with_learning_off() {
    let tmp = TempDir::new("ja_remove_bigrams");
    let udir = tmp.path.join("store_user");
    let ts = 1_750_000_000i64;
    let clk = Arc::new(move || ts);

    // 1. Direct JaStore::remove_learned prunes bigrams referencing surface (both prev and next)
    //    and persists cleaned ja_bigrams.tsv without disturbing unrelated bigrams.
    {
        let mut store = JaStore::new();
        store.init(
            udir.to_string_lossy().into_owned(),
            "",
            None,
            Some(clk.clone()),
        );
        store.learn("わたし", "渡し", true, None);
        store.learn_transition("今日", "渡し", true, None);
        store.learn_transition("渡し", "ます", true, None);
        store.learn_transition("今日", "天気", true, None);
        store.save();
        assert_eq!(store.lookup_next("今日", 10).len(), 2);
        assert_eq!(store.lookup_next("渡し", 10).len(), 1);

        assert!(store.remove_learned("わたし", "渡し"));
        let today_next: Vec<String> = store
            .lookup_next("今日", 10)
            .into_iter()
            .map(|m| m.surface)
            .collect();
        assert_eq!(today_next, vec!["天気"]);
        assert!(store.lookup_next("渡し", 10).is_empty());

        // Persisted ja_bigrams.tsv on disk reflects the pruning even before explicit save().
        let mut reloaded = JaStore::new();
        reloaded.init(
            udir.to_string_lossy().into_owned(),
            "",
            None,
            Some(clk.clone()),
        );
        let reloaded_today: Vec<String> = reloaded
            .lookup_next("今日", 10)
            .into_iter()
            .map(|m| m.surface)
            .collect();
        assert_eq!(reloaded_today, vec!["天気"]);
        assert!(reloaded.lookup_next("渡し", 10).is_empty());
    }

    // 2. Engine Ctrl+Delete in Conversion forgets existing learned {L} entry and prunes its
    //    ja_bigrams.tsv transitions even when learning == false.
    {
        let dict_path = tmp.path.join("ja.dict");
        fs::write(&dict_path, build_standard_fixture()).unwrap();
        let eng_dir = tmp.path.join("eng_user");
        let mut eng = make_japanese(&JapanesePaths {
            dict_file: dict_path.to_string_lossy().into_owned(),
            user_dir: eng_dir.to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        });
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), true);

        // Commit "日本語" then "渡し" to create learned entry + bigram ("日本語" -> "渡し").
        type_ascii(eng.as_mut(), "nihongo");
        eng.key(&Key::press(K_SPACE, 0));
        eng.key(&Key::press(K_RETURN, 0));
        assert_eq!(eng.take_commit(), "日本語");

        type_ascii(eng.as_mut(), "watashi");
        eng.key(&Key::press(K_SPACE, 0));
        eng.key(&Key::press(K_SPACE, 0));
        assert_eq!(eng.preedit().text(), "渡し");
        eng.key(&Key::press(K_RETURN, 0));
        assert_eq!(eng.take_commit(), "渡し");
        eng.save();

        let bigrams_before = fs::read_to_string(eng_dir.join("ja_bigrams.tsv")).unwrap();
        assert!(bigrams_before.contains("渡し"));

        // Disable learning, then forget "渡し" via Ctrl+Delete in Conversion.
        eng.apply_settings(&Settings::default(), false);
        eng.clear();
        type_ascii(eng.as_mut(), "watashi");
        eng.key(&Key::press(K_SPACE, 0));
        assert_eq!(eng.preedit().text(), "渡し");
        assert!(eng.page().items[0].learned);
        eng.key(&Key::press(K_DELETE, modifier::CTRL));
        assert_eq!(eng.preedit().text(), "私");
        eng.key(&Key::press(K_ESCAPE, 0));
        eng.key(&Key::press(K_ESCAPE, 0));

        let bigrams_after = fs::read_to_string(eng_dir.join("ja_bigrams.tsv")).unwrap();
        assert!(
            !bigrams_after.contains("渡し"),
            "ja_bigrams.tsv still referenced forgotten surface: {bigrams_after}"
        );
    }
}

#[test]
fn ja_store_remove_learned_reconciles_disk_bigrams_across_concurrent_stores() {
    let tmp = TempDir::new("ja_remove_bigrams_conc");
    let udir = tmp.path.join("user");
    let ts = 1_750_000_000i64;
    let clk = Arc::new(move || ts);

    let mut store_a = JaStore::new();
    store_a.init(
        udir.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    store_a.learn("わたし", "渡し", true, None);
    store_a.learn("かぶ", "株", true, None);
    store_a.save();

    // Store B independently saves an unrelated bigram ("東京" -> "駅") AND a disk-only bigram
    // referencing "渡し" ("今日" -> "渡し") while Store A's in-memory bigrams has neither.
    let mut store_b = JaStore::new();
    store_b.init(
        udir.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    store_b.learn_transition("東京", "駅", true, None);
    store_b.learn_transition("今日", "渡し", true, None);
    store_b.save();

    // Store A forgets "渡し": must prune disk-only "今日" -> "渡し" AND preserve Store B's "東京" -> "駅".
    assert!(store_a.remove_learned("わたし", "渡し"));

    let mut verify1 = JaStore::new();
    verify1.init(
        udir.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    assert!(verify1.lookup_exact("わたし").is_empty());
    assert!(
        verify1.lookup_next("今日", 5).is_empty(),
        "disk-only bigram referencing forgotten surface must be pruned"
    );
    let tokyo_next: Vec<String> = verify1
        .lookup_next("東京", 5)
        .into_iter()
        .map(|m| m.surface)
        .collect();
    assert_eq!(
        tokyo_next,
        vec!["駅"],
        "unrelated bigram saved by concurrent Store B must survive"
    );

    // Also verify when Store A has an in-memory bigram referencing "株" while Store B saved
    // a new unrelated bigram ("大阪" -> "城") on disk.
    store_a.learn_transition("私", "株", true, None);
    store_b.learn_transition("大阪", "城", true, None);
    store_b.save();

    assert!(store_a.remove_learned("かぶ", "株"));

    let mut verify2 = JaStore::new();
    verify2.init(
        udir.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    assert!(verify2.lookup_exact("かぶ").is_empty());
    assert!(verify2.lookup_next("私", 5).is_empty());
    assert_eq!(
        verify2
            .lookup_next("大阪", 5)
            .into_iter()
            .map(|m| m.surface)
            .collect::<Vec<_>>(),
        vec!["城"]
    );
    assert_eq!(
        verify2
            .lookup_next("東京", 5)
            .into_iter()
            .map(|m| m.surface)
            .collect::<Vec<_>>(),
        vec!["駅"]
    );

    // 3. Do not resurrect a bigram deleted by Store A when Store B (which loaded the same
    //    bigram earlier) records a new unsaved local bigram and forgets a different surface.
    let tmp_res = TempDir::new("ja_remove_bigrams_no_resurrect");
    let res_dir = tmp_res.path.join("user");
    {
        let mut seed = JaStore::new();
        seed.init(
            res_dir.to_string_lossy().into_owned(),
            "",
            None,
            Some(clk.clone()),
        );
        seed.learn("わたし", "渡し", true, None);
        seed.learn("べつ", "別語", true, None);
        seed.learn_transition("今日", "渡し", true, None);
        seed.learn_transition("東京", "駅", true, None);
        seed.save();
    }

    let mut sa = JaStore::new();
    let mut sb = JaStore::new();
    sa.init(
        res_dir.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    sb.init(
        res_dir.to_string_lossy().into_owned(),
        "",
        None,
        Some(clk.clone()),
    );
    assert_eq!(sa.lookup_next("今日", 5).len(), 1);
    assert_eq!(sb.lookup_next("今日", 5).len(), 1);

    // Store A deletes "渡し" (pruning "今日" -> "渡し" from disk).
    assert!(sa.remove_learned("わたし", "渡し"));

    // Store B (still holding stale "今日" -> "渡し" in memory) records a new unsaved local
    // bigram ("春" -> "風") and forgets a different surface ("別語").
    sb.learn_transition("春", "風", true, None);
    assert!(sb.remove_learned("べつ", "別語"));

    // "今日" -> "渡し" must NOT be resurrected in Store B or on disk, while Store B's new local
    // bigram ("春" -> "風") and surviving disk bigram ("東京" -> "駅") are preserved.
    assert!(
        sb.lookup_next("今日", 5).is_empty(),
        "Store B must drop stale deleted bigram after reconciling with disk"
    );
    assert_eq!(
        sb.lookup_next("春", 5)
            .into_iter()
            .map(|m| m.surface)
            .collect::<Vec<_>>(),
        vec!["風"]
    );
    assert_eq!(
        sb.lookup_next("東京", 5)
            .into_iter()
            .map(|m| m.surface)
            .collect::<Vec<_>>(),
        vec!["駅"]
    );

    let mut verify3 = JaStore::new();
    verify3.init(res_dir.to_string_lossy().into_owned(), "", None, Some(clk));
    assert!(
        verify3.lookup_next("今日", 5).is_empty(),
        "deleted bigram must not be resurrected on disk by Store B"
    );
    assert_eq!(
        verify3
            .lookup_next("春", 5)
            .into_iter()
            .map(|m| m.surface)
            .collect::<Vec<_>>(),
        vec!["風"]
    );
    assert_eq!(
        verify3
            .lookup_next("東京", 5)
            .into_iter()
            .map(|m| m.surface)
            .collect::<Vec<_>>(),
        vec!["駅"]
    );
}

#[test]
fn wave2_www_literal_rank0_and_enter_commit_real_dict() {
    let dict = repo_ja_dict();
    if !dict.exists() {
        return;
    }
    let tmp = TempDir::new("wave2_www_real");
    let mut eng = make_japanese(&JapanesePaths {
        dict_file: dict.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());

    for slang in ["www", "wwww", "wwwww"] {
        type_ascii(eng.as_mut(), slang);
        assert_eq!(eng.preedit().text(), slang);
        let cands = eng.candidates(10);
        assert!(!cands.is_empty());
        assert_eq!(cands[0].text, slang, "rank 0 must be literal {slang}");
        eng.key(&Key::press(K_RETURN, 0));
        assert_eq!(eng.take_commit(), slang);
    }

    type_ascii(eng.as_mut(), "arigatouwww");
    assert_eq!(eng.preedit().text(), "ありがとうwww");
    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "ありがとうwww");
}

#[test]
fn wave2_bunsetsu_shrink_splitting_multikana_romaji_preserves_aux_and_fkeys() {
    let dict = repo_ja_dict();
    if !dict.exists() {
        return;
    }
    let tmp = TempDir::new("wave2_kyouha_shrink");
    let mut eng = make_japanese(&JapanesePaths {
        dict_file: dict.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());

    type_ascii(eng.as_mut(), "kyouha");
    assert_eq!(eng.preedit().text(), "きょうは");
    eng.key(&Key::press(K_SPACE, 0));
    // Shrink segment 0 all the way down to 1 kana (reading "き"), splitting "kyo" between "き" and "ょ".
    for _ in 0..4 {
        if eng.input() != "き" && eng.aux().starts_with("き  ") {
            break;
        }
        eng.key(&Key::press(K_LEFT, modifier::SHIFT));
    }
    assert_eq!(eng.preedit().segments[0].text.chars().count(), 1);
    let aux = eng.aux();
    assert!(
        !aux.contains("kyo"),
        "aux must not leak full 'kyo' after splitting 'きょ': {aux:?}"
    );
    assert!(
        aux.starts_with("き  1/"),
        "expected aux starting with 'き  1/', got {aux:?}"
    );

    // F9/F10 on the split "き" segment must not duplicate "ょ"/"ヨ".
    eng.key(&Key::press(K_F9, 0));
    let f9_text = eng.preedit().text();
    assert!(
        !f9_text.contains("kyo") && f9_text.matches(['ょ', 'ョ', 'ヨ']).count() == 1,
        "F9 duplicated split tail: {f9_text:?}"
    );
    assert!(eng.aux().is_empty());
    assert_eq!(eng.highlighted(), -1);

    eng.key(&Key::press(K_F10, 0));
    let f10_text = eng.preedit().text();
    assert!(
        !f10_text.contains("kyo") && f10_text.matches(['ょ', 'ョ', 'ヨ']).count() == 1,
        "F10 duplicated split tail: {f10_text:?}"
    );
    assert!(eng.aux().is_empty());
    assert_eq!(eng.highlighted(), -1);
}

#[test]
fn wave2_f9_f10_case_cycle_dedup_and_aux_consistency() {
    let tmp = TempDir::new("wave2_fkey_dedup");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();
    let mut eng = make_japanese(&JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());

    // Single letter has only 2 unique case forms: a -> A -> a (no duplicate A).
    type_ascii(eng.as_mut(), "a");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "a");
    assert!(eng.aux().is_empty());
    assert_eq!(eng.highlighted(), -1);
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "A");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "a");
    eng.clear();

    // Digits have only 1 unique form: F9/F10 stay consistent without duplicate cycle steps.
    type_ascii(eng.as_mut(), "a2026");
    eng.key(&Key::press(K_HOME, 0));
    eng.key(&Key::press(K_DELETE, 0));
    assert_eq!(eng.preedit().text(), "2026");
    eng.key(&Key::press(K_F9, 0));
    assert_eq!(eng.preedit().text(), "２０２６");
    eng.key(&Key::press(K_F9, 0));
    assert_eq!(eng.preedit().text(), "２０２６");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "2026");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "2026");
    eng.clear();

    // Multi-letter word cycles cleanly through lower -> UPPER -> Title -> lower.
    type_ascii(eng.as_mut(), "nihongo");
    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.highlighted() >= 0);
    assert!(!eng.aux().is_empty());
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "nihongo");
    assert!(eng.aux().is_empty());
    assert_eq!(eng.highlighted(), -1);
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "NIHONGO");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "Nihongo");
    eng.key(&Key::press(K_F10, 0));
    assert_eq!(eng.preedit().text(), "nihongo");
}

#[test]
fn wave2_prediction_editing_and_cursor_keys_return_to_composition() {
    let tmp = TempDir::new("wave2_pred_keys");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();
    let mut eng = make_japanese(&JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());

    // Left returns from Prediction to Composition and moves cursor left by 1 char.
    type_ascii(eng.as_mut(), "nihongo");
    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.aux().contains("1/"));
    assert!(eng.key(&Key::press(K_LEFT, 0)));
    assert_eq!(eng.preedit().text(), "にほんご");
    assert_eq!(eng.preedit().cursor as usize, "にほん".len());
    assert_eq!(eng.aux(), "nihongo");

    // Delete in Prediction returns to Composition and deletes char after cursor ("ご").
    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.aux().contains("1/"));
    assert!(eng.key(&Key::press(K_DELETE, 0)));
    assert_eq!(eng.preedit().text(), "にほん");
    assert_eq!(eng.aux(), "nihon");

    // Home / End / Right in Prediction all return to Composition and move cursor accurately.
    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.key(&Key::press(K_HOME, 0)));
    assert_eq!(eng.preedit().text(), "にほん");
    assert_eq!(eng.preedit().cursor, 0);

    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.key(&Key::press(K_RIGHT, 0)));
    assert_eq!(eng.preedit().text(), "にほん");
    assert_eq!(eng.preedit().cursor as usize, "に".len());

    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.key(&Key::press(0xff57, 0))); // End
    assert_eq!(eng.preedit().text(), "にほん");
    assert_eq!(eng.preedit().cursor as usize, "にほん".len());

    // Ctrl+Up / Ctrl+Down in Prediction act as Home / End (matching Composition).
    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.key(&Key::press(K_UP, modifier::CTRL)));
    assert_eq!(eng.preedit().text(), "にほん");
    assert_eq!(eng.preedit().cursor, 0);
    assert_eq!(eng.aux(), "nihon");

    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.key(&Key::press(K_DOWN, modifier::CTRL)));
    assert_eq!(eng.preedit().text(), "にほん");
    assert_eq!(eng.preedit().cursor as usize, "にほん".len());
    assert_eq!(eng.aux(), "nihon");
}

#[test]
fn wave2_caps_lock_not_swallowed_and_does_not_corrupt_composition() {
    let tmp = TempDir::new("wave2_caps_lock");
    let dict_path = tmp.path.join("ja.dict");
    fs::write(&dict_path, build_standard_fixture()).unwrap();
    let mut eng = make_japanese(&JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: tmp.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    });
    assert!(eng.available());

    let k_caps = sebtype_core::keysym::CAPS_LOCK;

    // Composition: Caps_Lock passes through untouched and toggling back keeps romaji working.
    type_ascii(eng.as_mut(), "nihongo");
    assert!(!eng.key(&Key::press(k_caps, 0)));
    assert_eq!(eng.preedit().text(), "にほんご");
    assert!(!eng.key(&Key::press(k_caps, modifier::LOCK)));
    assert_eq!(eng.preedit().text(), "にほんご");
    type_ascii(eng.as_mut(), "desu");
    assert_eq!(eng.preedit().text(), "にほんごです");

    // Prediction: Caps_Lock passes through without dropping Prediction state.
    eng.key(&Key::press(K_TAB, 0));
    assert!(eng.aux().contains("1/"));
    assert!(!eng.key(&Key::press(k_caps, 0)));
    assert!(eng.aux().contains("1/"));

    // Conversion: Caps_Lock passes through without corrupting segments.
    eng.key(&Key::press(K_ESCAPE, 0));
    eng.key(&Key::press(K_SPACE, 0));
    let conv_text = eng.preedit().text();
    assert!(!eng.key(&Key::press(k_caps, 0)));
    assert_eq!(eng.preedit().text(), conv_text);

    // Typing a printable key with modifier::LOCK active flushes cleanly and passes through.
    assert!(!eng.key(&Key::press(b'A' as u32, modifier::LOCK)));
    assert_eq!(eng.take_commit(), conv_text);
    assert!(!eng.composing());

    // In Precomposition, printable keys with modifier::LOCK pass straight through.
    assert!(!eng.key(&Key::press(b'B' as u32, modifier::LOCK)));
    assert!(!eng.composing());
    assert!(eng.take_commit().is_empty());
}
