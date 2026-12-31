use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use flate2::write::DeflateEncoder;
use flate2::Compression;

use sebtype_data::{chinese, emoji, en_dict, japanese, util, v202, wubi};
use sebtype_english::EnDict;
use sebtype_japanese::JaDict;
use sebtype_pinyin::PinyinDict;
use sebtype_wubi::WubiDict;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn temp_test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sebtype-data-test-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn v202_exact_byte_for_byte_roundtrip_on_checked_in_en_us_dict() {
    let path = repo_root().join("data/en-dict/en_US.dict");
    let original = fs::read(&path).expect("read data/en-dict/en_US.dict");
    let (attrs, words) = v202::decode(&original).expect("v202::decode");
    assert!(
        words.len() > 150_000,
        "unexpectedly small dict: {}",
        words.len()
    );
    assert!(words.contains_key("GitHub"));
    assert!(words.contains_key("lol"));
    assert!(!words.contains_key("WOR"));
    assert!(!words.contains_key("wat"));

    let reencoded = v202::encode(&attrs, &words);
    assert_eq!(
        reencoded.len(),
        original.len(),
        "re-encoded v202 length mismatch"
    );
    assert_eq!(
        reencoded, original,
        "re-encoded en_US.dict must match checked-in bytes identically"
    );

    let mut reader = EnDict::new();
    assert!(reader.open_buffer(reencoded));
    assert!(reader.valid());
    let gh_cps: Vec<u32> = "GitHub".chars().map(|c| c as u32).collect();
    let info = reader.lookup(&gh_cps);
    assert!(info.found && !info.not_a_word && !info.offensive);
}

#[test]
fn en_dict_helpers_and_synthetic_v202_reader_roundtrip() {
    // MsgPack cBpack decoding test: [ {"format":"cB","version":1}, ["the", "123", "ai"], ["github"] ]
    let mut mp = Vec::new();
    mp.push(0x93); // array(3)
    mp.push(0x82); // map(2)
    mp.push(0xA6);
    mp.extend_from_slice(b"format");
    mp.push(0xA2);
    mp.extend_from_slice(b"cB");
    mp.push(0xA7);
    mp.extend_from_slice(b"version");
    mp.push(0x01);
    mp.push(0x93); // bucket 0
    mp.push(0xA3);
    mp.extend_from_slice(b"the");
    mp.push(0xA3);
    mp.extend_from_slice(b"123");
    mp.push(0xA2);
    mp.extend_from_slice(b"ai");
    mp.push(0x91); // bucket 1
    mp.push(0xA6);
    mp.extend_from_slice(b"github");

    let (parsed, end) = en_dict::decode_msgpack(&mp, 0).expect("decode_msgpack");
    assert_eq!(end, mp.len());
    if let en_dict::MsgPack::Array(items) = parsed {
        assert_eq!(items.len(), 3);
    } else {
        panic!("expected array");
    }

    assert!(en_dict::is_plain_word("hello"));
    assert!(en_dict::is_plain_word("don't"));
    assert!(!en_dict::is_plain_word("'leading"));
    assert!(!en_dict::is_plain_word("two'apos's"));
    assert!(!en_dict::is_plain_word("abc123"));

    let src = HashMap::from([
        ("a".to_string(), 1.0),
        ("b".to_string(), 5.0),
        ("c".to_string(), 9.0),
    ]);
    let ref_map = HashMap::from([
        ("a".to_string(), 10u8),
        ("b".to_string(), 100u8),
        ("c".to_string(), 240u8),
    ]);
    let scaled = en_dict::rescale(&src, &ref_map);
    assert_eq!(scaled["a"], 10);
    assert_eq!(scaled["b"], 100);
    assert_eq!(scaled["c"], 240);

    // Synthetic v202 dict with shortcuts, offensive flag, not_a_word, and non-ASCII char
    let attrs = vec![
        ("dictionary".to_string(), "main:en_us".to_string()),
        ("locale".to_string(), "en_US".to_string()),
    ];
    let mut words = BTreeMap::new();
    words.insert(
        "hello".to_string(),
        v202::WordEntry {
            freq: 200,
            not_a_word: false,
            offensive: false,
            shortcuts: vec![],
        },
    );
    words.insert(
        "i".to_string(),
        v202::WordEntry {
            freq: 220,
            not_a_word: false,
            offensive: false,
            shortcuts: vec![("I".to_string(), 15)],
        },
    );
    words.insert(
        "wierd".to_string(),
        v202::WordEntry {
            freq: 100,
            not_a_word: true,
            offensive: false,
            shortcuts: vec![("weird".to_string(), 15)],
        },
    );
    words.insert(
        "café".to_string(),
        v202::WordEntry {
            freq: 140,
            not_a_word: false,
            offensive: false,
            shortcuts: vec![],
        },
    );
    let blob = v202::encode(&attrs, &words);
    let (dec_attrs, dec_words) = v202::decode(&blob).expect("decode synthetic v202");
    assert_eq!(dec_attrs, attrs);
    assert_eq!(dec_words, words);

    let mut dict = EnDict::new();
    assert!(dict.open_buffer(blob));
    let hello = dict.lookup(&"hello".chars().map(|c| c as u32).collect::<Vec<_>>());
    assert!(hello.found && hello.freq == 200 && !hello.not_a_word);
    let typo = dict.lookup(&"wierd".chars().map(|c| c as u32).collect::<Vec<_>>());
    assert!(typo.found && typo.not_a_word);
    let cafe = dict.lookup(&"café".chars().map(|c| c as u32).collect::<Vec<_>>());
    assert!(cafe.found && cafe.freq == 140);
}

#[test]
fn emoji_builder_matches_make_py_format_byte_for_byte() {
    let emoji_test = "\
# group: Smileys & Emotion
1F600                                      ; fully-qualified     # 😀 E1.0 grinning face
2764 FE0F                                  ; fully-qualified     # ❤️ E0.6 red heart
2764                                       ; unqualified           # ❤ E0.6 red heart
# group: People & Body
1F44D                                      ; fully-qualified     # 👍 E0.6 thumbs up
1F44D 1F3FB                                ; fully-qualified     # 👍🏻 E1.0 thumbs up: light skin tone
1F44D 1F3FC                                ; fully-qualified     # 👍🏼 E1.0 thumbs up: medium-light skin tone
1F44D 1F3FD                                ; fully-qualified     # 👍🏽 E1.0 thumbs up: medium skin tone
1F44D 1F3FE                                ; fully-qualified     # 👍🏾 E1.0 thumbs up: medium-dark skin tone
1F44D 1F3FF                                ; fully-qualified     # 👍🏿 E1.0 thumbs up: dark skin tone
# group: Component
1F3FB                                      ; component             # 🏻 E1.0 light skin tone
";
    let ann_en = r#"{"annotations":{"annotations":{"😀":{"default":["face","grin","grinning face"],"tts":["grinning face"]},"❤":{"default":["heart","red heart"],"tts":["red heart"]},"👍":{"default":["+1","thumbs up"],"tts":["thumbs up"]}}}}"#;
    let der_en = r#"{"annotationsDerived":{"annotations":{"😀":{"default":["derived"],"tts":["derived grinning"]}}}}"#;
    let ann_zh = r#"{"annotations":{"annotations":{"😀":{"default":["笑脸","嘿嘿"],"tts":["嘿嘿"]},"❤":{"default":["红心","心"],"tts":["红心"]}}}}"#;
    let der_zh = r#"{"annotationsDerived":{"annotations":{}}}"#;
    let ann_ja = r#"{"annotations":{"annotations":{"😀":{"default":["にっこり","笑顔"],"tts":["にっこり笑う"]}}}}"#;
    let der_ja = r#"{"annotationsDerived":{"annotations":{}}}"#;
    let ascii = fs::read_to_string(repo_root().join("data/emoji/ascii.txt")).unwrap();

    let got = emoji::generate_emoji_text(
        emoji_test, ann_en, der_en, ann_zh, der_zh, ann_ja, der_ja, &ascii,
    )
    .expect("generate_emoji_text");

    let expected_prefix = "\
# Smileys & Emotion
😀\tgrinning face\t嘿嘿\tにっこり笑う\t\tface|grin\t笑脸\tにっこり|笑顔
❤️\tred heart\t红心\tred heart\t\theart\t心
# People & Body
👍\tthumbs up\tthumbs up\tthumbs up\t👍🏻 👍🏼 👍🏽 👍🏾 👍🏿\t+1
# ASCII
:)\tsmiley face\t笑脸\t笑顔";
    assert!(
        got.starts_with(expected_prefix),
        "emoji output mismatch:\nGOT:\n{}",
        &got[..got.len().min(500)]
    );
    assert!(!got.contains("# Component"));
    assert!(got.ends_with('\n'));
}

#[test]
fn wubi_builder_roundtrip_with_sebtype_wubi_and_checked_in_header() {
    let wbx = "\
[描述]
名称=五笔字型
[数据]
g 一
ggll 一一
a 工
aaaa 工
gggg 王
kh 兄
qwer 测试词
zz !
";
    let entries = wubi::parse_wbx(wbx).expect("parse_wbx");
    // "zz" is skipped because 'z' is wildcard, not 'a'..'y'
    assert_eq!(entries.len(), 7);

    let jieba = HashMap::from([
        ("一".to_string(), 500_000i64),
        ("测试词".to_string(), 1000i64),
    ]);
    let s2t_chars = vec![('后' as u32, '後' as u32), ('国' as u32, '國' as u32)];
    let t2s_chars = vec![('後' as u32, '后' as u32), ('國' as u32, '国' as u32)];
    let s2t_phrases = vec![("皇后".to_string(), "皇后".to_string())];
    let t2s_phrases = vec![];

    let (blob, stats) = wubi::pack_wb86_dict(
        &entries,
        &jieba,
        &s2t_chars,
        &t2s_chars,
        &s2t_phrases,
        &t2s_phrases,
    )
    .expect("pack_wb86_dict");
    assert_eq!(stats.entries, 7);

    let mut dict = WubiDict::new();
    assert!(dict.open_buffer(blob));
    assert!(dict.valid());
    assert!(dict.verify_checksum());
    assert_eq!(dict.entry_count(), 7);

    let exact_g = dict.lookup_exact("g", 5);
    assert_eq!(exact_g.len(), 1);
    assert_eq!(exact_g[0].text, "一");

    let rev = dict.lookup_reverse("工").expect("reverse lookup for 工");
    assert_eq!(rev.short_code, "a");
    assert_eq!(rev.full_code, "aaaa");

    let wc = dict.lookup_wildcard("zwer", 5);
    assert!(wc.iter().any(|m| m.text == "测试词"));

    // OpenCC phrase identity exception overrides single-char mapping
    assert_eq!(dict.to_traditional("皇后和以后"), "皇后和以後");
    assert_eq!(dict.to_simplified("中國"), "中国");

    // Cross-check checked-in data/wubi/wb86.dict header & CRC
    let checked_in = fs::read(repo_root().join("data/wubi/wb86.dict")).unwrap();
    assert_eq!(&checked_in[0..4], b"SBWB");
    assert_eq!(u32::from_le_bytes(checked_in[4..8].try_into().unwrap()), 1);
    assert_eq!(
        u32::from_le_bytes(checked_in[16..20].try_into().unwrap()),
        util::crc32(&checked_in[24..])
    );
    let mut prod = WubiDict::new();
    assert!(prod.open_buffer(checked_in));
    assert!(prod.verify_checksum());
}

#[test]
fn japanese_builder_roundtrip_with_sebtype_japanese_and_checked_in_header() {
    let tmp = temp_test_dir("ja");
    fs::create_dir_all(tmp.join("dictionary_oss")).unwrap();
    fs::create_dir_all(tmp.join("rules")).unwrap();
    fs::create_dir_all(tmp.join("preedit")).unwrap();
    fs::create_dir_all(tmp.join("single_kanji")).unwrap();
    fs::create_dir_all(tmp.join("symbol")).unwrap();
    fs::create_dir_all(tmp.join("emoticon")).unwrap();
    fs::create_dir_all(tmp.join("emoji")).unwrap();

    fs::write(
        tmp.join("dictionary_oss/id.def"),
        "0 BOS/EOS,*,*,*,*,*,*\n1 名詞,一般,*,*,*,*,*\n2 助詞,格助詞,一般,*,*,*,*\n",
    )
    .unwrap();
    fs::write(
        tmp.join("rules/boundary.def"),
        "PREFIX 助詞,* 500\nSUFFIX 名詞,一般,* 250\n",
    )
    .unwrap();
    fs::write(
        tmp.join("rules/segmenter.def"),
        "名詞,* 助詞,* false\n* * true\n",
    )
    .unwrap();
    fs::write(
        tmp.join("dictionary_oss/connection_single_column.txt"),
        "3\n0\n1024\n2048\n1024\n512\n30000\n1024\n1024\n0\n",
    )
    .unwrap();
    fs::write(
        tmp.join("rules/user_pos.def"),
        "名詞\tNOUN\tnoun\t名詞,一般,*,*,*,*,*\t0\n",
    )
    .unwrap();
    fs::write(
        tmp.join("dictionary_oss/suffix.txt"),
        "たち\t1\t1\t3200\t達\n",
    )
    .unwrap();
    fs::write(
        tmp.join("dictionary_oss/reading_correction.tsv"),
        "雰囲気\tふいんき\tふんいき\n",
    )
    .unwrap();
    fs::write(
        tmp.join("preedit/romanji-hiragana.tsv"),
        "a\tあ\t\nkk\tっ\tk\n",
    )
    .unwrap();
    fs::write(tmp.join("preedit/qwerty_mobile-hiragana.tsv"), "a\tあ\t\n").unwrap();
    fs::write(tmp.join("single_kanji/single_kanji.tsv"), "ねこ\t猫\n").unwrap();
    fs::write(
        tmp.join("single_kanji/variant_rule.txt"),
        "旧字体\n國\t国\n",
    )
    .unwrap();
    fs::write(
        tmp.join("symbol/symbol.tsv"),
        "POS\tVALUE\tREADING\tDESC\n記号\t「」\tかっこ\t鍵括弧\n",
    )
    .unwrap();
    fs::write(
        tmp.join("emoticon/emoticon.tsv"),
        "VALUE\tREADING\n(^_^)\tにこ\n",
    )
    .unwrap();
    fs::write(tmp.join("emoji/emoji_data.tsv"), "0\t😀\tえがお\t\t笑顔\n").unwrap();

    let features = japanese::load_id_def(&tmp.join("dictionary_oss/id.def")).unwrap();
    let pos_count = features.len();
    let (prefix_pen, suffix_pen) =
        japanese::compile_boundary_def(&tmp.join("rules/boundary.def"), &features).unwrap();
    let (seg_rid, seg_lid, seg_rc, seg_lc, seg_bits) =
        japanese::compile_segmenter_def(&tmp.join("rules/segmenter.def"), &features).unwrap();
    let conn_bytes = japanese::compile_connection_matrix(
        &tmp.join("dictionary_oss/connection_single_column.txt"),
        pos_count,
    )
    .unwrap();
    let user_pos = japanese::load_user_pos_def(&tmp.join("rules/user_pos.def"), &features).unwrap();

    // Build miniature ENTR/STRP/TRIE/POST with all three surface encodings (STRP, EQ_READING, EQ_KATAKANA)
    let mut strp = util::StringPool::new();
    let entries_raw = [
        ("ねこ", "猫", 1u16, 1u16, 4000i16),
        ("ねこ", "ねこ", 1u16, 1u16, 4500i16),
        ("ねこ", "ネコ", 1u16, 1u16, 4800i16),
        ("は", "は", 2u16, 2u16, 1500i16),
    ];
    let mut entr_bytes = Vec::new();
    for v in [entries_raw.len() as u32, 0, 0, 0] {
        entr_bytes.extend_from_slice(&v.to_le_bytes());
    }
    let mut postings_by_key: BTreeMap<Vec<u8>, Vec<u32>> = BTreeMap::new();
    for (eid, (r, s, lid, rid, cost)) in entries_raw.iter().enumerate() {
        let (off, len) = if s == r {
            (japanese::K_SURF_EQ_READING, 0u16)
        } else if *s == japanese::hiragana_to_katakana(r) {
            (japanese::K_SURF_EQ_KATAKANA, 0u16)
        } else {
            let (o, l) = strp.intern(s);
            (o, l as u16)
        };
        entr_bytes.extend_from_slice(&off.to_le_bytes());
        entr_bytes.extend_from_slice(&len.to_le_bytes());
        entr_bytes.extend_from_slice(&lid.to_le_bytes());
        entr_bytes.extend_from_slice(&rid.to_le_bytes());
        entr_bytes.extend_from_slice(&cost.to_le_bytes());
        postings_by_key
            .entry(japanese::encode_reading(r).unwrap())
            .or_default()
            .push(eid as u32);
    }
    let strp_bytes = strp.into_bytes();
    let (trie_bytes, post_bytes, node_cnt, _edge_cnt, post_cnt) =
        japanese::build_trie_and_postings(&postings_by_key);

    // BIGR: entry 0 (猫) -> entry 3 (は) delta -300
    let mut bigr_bytes = Vec::new();
    for v in [1u32, 1u32, 0u32, 0u32] {
        bigr_bytes.extend_from_slice(&v.to_le_bytes());
    }
    bigr_bytes.extend_from_slice(&0u32.to_le_bytes());
    bigr_bytes.extend_from_slice(&0u32.to_le_bytes());
    bigr_bytes.extend_from_slice(&1u16.to_le_bytes());
    bigr_bytes.extend_from_slice(&0u16.to_le_bytes());
    bigr_bytes.extend_from_slice(&3u32.to_le_bytes());
    bigr_bytes.extend_from_slice(&(-300i16).to_le_bytes());
    bigr_bytes.extend_from_slice(&0u16.to_le_bytes());

    let mut bnds_bytes = Vec::new();
    for v in [
        pos_count as u32,
        seg_rc as u32,
        seg_lc as u32,
        seg_bits.len() as u32,
    ] {
        bnds_bytes.extend_from_slice(&v.to_le_bytes());
    }
    for &x in &prefix_pen {
        bnds_bytes.extend_from_slice(&x.to_le_bytes());
    }
    for &x in &suffix_pen {
        bnds_bytes.extend_from_slice(&x.to_le_bytes());
    }
    for &x in &seg_rid {
        bnds_bytes.extend_from_slice(&x.to_le_bytes());
    }
    for &x in &seg_lid {
        bnds_bytes.extend_from_slice(&x.to_le_bytes());
    }
    bnds_bytes.extend_from_slice(&seg_bits);

    let sufx_bytes = japanese::build_sufx_section(&tmp).unwrap();
    let rcor_bytes = japanese::build_rcor_section(&tmp).unwrap();
    let roma_bytes = japanese::build_roma_section(&tmp).unwrap();
    let sknj_bytes = japanese::build_sknj_section(&tmp).unwrap();
    let symb_bytes =
        japanese::build_symb_section(&tmp, &tmp.join("nonexistent-emoji.txt")).unwrap();
    let mut usrp_bytes = Vec::new();
    for v in [user_pos.len() as u32, 0, 0, 0] {
        usrp_bytes.extend_from_slice(&v.to_le_bytes());
    }
    for (pt, l, r, c) in &user_pos {
        usrp_bytes.extend_from_slice(&pt.to_le_bytes());
        usrp_bytes.extend_from_slice(&l.to_le_bytes());
        usrp_bytes.extend_from_slice(&r.to_le_bytes());
        usrp_bytes.extend_from_slice(&c.to_le_bytes());
    }

    let first_u32 = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let blob = japanese::pack_ja_dict(&[
        ("TRIE", trie_bytes, node_cnt as u32),
        ("POST", post_bytes, post_cnt as u32),
        ("ENTR", entr_bytes, entries_raw.len() as u32),
        ("STRP", strp_bytes.clone(), strp_bytes.len() as u32),
        ("CONN", conn_bytes, pos_count as u32),
        ("BIGR", bigr_bytes, 1),
        ("BNDS", bnds_bytes, pos_count as u32),
        ("SUFX", sufx_bytes.clone(), first_u32(&sufx_bytes)),
        ("RCOR", rcor_bytes.clone(), first_u32(&rcor_bytes)),
        ("ROMA", roma_bytes.clone(), first_u32(&roma_bytes)),
        ("SKNJ", sknj_bytes.clone(), first_u32(&sknj_bytes)),
        ("SYMB", symb_bytes.clone(), first_u32(&symb_bytes)),
        ("USRP", usrp_bytes, user_pos.len() as u32),
    ]);

    let mut dict = JaDict::new();
    assert!(dict.open_buffer(blob));
    assert!(dict.valid());
    assert!(dict.verify_checksum());
    assert_eq!(dict.entry_count(), 4);
    assert_eq!(dict.entry_surface(0, "ねこ"), "猫");
    assert_eq!(dict.entry_surface(1, "ねこ"), "ねこ");
    assert_eq!(dict.entry_surface(2, "ねこ"), "ネコ");
    assert_eq!(dict.conn_cost(1, 1), 512);
    assert_eq!(dict.conn_cost(1, 2), sebtype_japanese::CONN_INVALID_COST);
    assert!(!dict.is_bunsetsu_boundary(1, 2));
    assert!(dict.is_bunsetsu_boundary(2, 1));
    assert_eq!(dict.prefix_penalty(2), 500);
    assert_eq!(dict.suffix_penalty(1), 250);
    assert_eq!(dict.bigram_delta(0, 3), -300);
    assert_eq!(dict.suffix_count(), 1);
    assert_eq!(dict.lookup_reading_corrections("ふいんき").len(), 1);
    assert_eq!(dict.roma_rule_count(), 2);
    assert_eq!(dict.lookup_single_kanji("ねこ"), "猫");
    assert_eq!(dict.lookup_variant_desc("國"), "国の旧字体");
    assert!(!dict.lookup_symbols("かっこ").is_empty());
    assert_eq!(dict.lookup_user_pos(1).cost, 5000);

    let _ = fs::remove_dir_all(&tmp);

    // Cross-check checked-in data/japanese/ja.dict header & CRC
    let checked_in = fs::read(repo_root().join("data/japanese/ja.dict")).unwrap();
    assert_eq!(&checked_in[0..4], b"SBJA");
    assert_eq!(u32::from_le_bytes(checked_in[4..8].try_into().unwrap()), 1);
    assert_eq!(
        u32::from_le_bytes(checked_in[20..24].try_into().unwrap()),
        13
    );
    let mut prod = JaDict::new();
    assert!(prod.open_buffer(checked_in));
    assert!(prod.verify_checksum());
}

#[test]
fn chinese_builder_roundtrip_with_sebtype_pinyin_and_checked_in_header() {
    // Tone stripping edge cases
    assert_eq!(chinese::strip_tone("lǜ"), Some("lv"));
    assert_eq!(chinese::strip_tone("lüe4"), Some("lve"));
    assert_eq!(chinese::strip_tone("ju:4"), Some("ju"));
    assert_eq!(chinese::strip_tone("nü3"), Some("nv"));
    assert_eq!(chinese::strip_tone("zhōng"), Some("zhong"));
    assert_eq!(chinese::strip_tone("ế"), Some("e"));
    assert_eq!(chinese::strip_tone("r5"), Some("er"));
    assert_eq!(chinese::strip_tone("ḿ"), Some("m"));
    assert_eq!(chinese::strip_tone("n̄"), Some("n"));

    let sid_zhong = chinese::syl_to_id("zhong").unwrap();
    let sid_guo = chinese::syl_to_id("guo").unwrap();
    let sid_ren = chinese::syl_to_id("ren").unwrap();

    let chars = vec![
        ('中' as u32, vec![sid_zhong]),
        ('人' as u32, vec![sid_ren]),
        ('国' as u32, vec![sid_guo]),
    ];
    // chars_sorted order: 中(0x4E2D)=0, 人(0x4EBA)=1, 国(0x56FD)=2
    let words = vec![
        (vec![0u16], -512),       // 0: 中
        (vec![2u16], -768),       // 1: 国
        (vec![1u16], -640),       // 2: 人
        (vec![0u16, 2u16], -256), // 3: 中国
    ];
    let postings = vec![
        (vec![sid_zhong], 0u32, 0),
        (vec![sid_guo], 1u32, 0),
        (vec![sid_ren], 2u32, 0),
        (vec![sid_zhong, sid_guo], 3u32, 0),
    ];
    let key_zg = (2u32 << 25)
        | ((chinese::initial_of("zhong") as u32) << 20)
        | ((chinese::initial_of("guo") as u32) << 15);
    let abbr_map = BTreeMap::from([(key_zg, vec![3u32])]);
    let bigrams = BTreeMap::from([(3u32, vec![(2u32, 128)])]); // 中国 -> 人 (-2.0)

    let blob = chinese::pack_zh_dict(&chinese::ZhPackInput {
        chars: &chars,
        words: &words,
        postings_by_syls: &postings,
        abbr_map: &abbr_map,
        bigrams: &bigrams,
        s2t_chars: &[('国' as u32, '國' as u32)],
        t2s_chars: &[('國' as u32, '国' as u32)],
        s2t_phrases: &[],
        t2s_phrases: &[],
        emoji_entries: &[("中国".to_string(), "🇨🇳".to_string())],
        latn_entries: &[
            ("github".to_string(), "GitHub".to_string(), -512, 1),
            ("d".to_string(), "的".to_string(), -128, 2),
        ],
    });

    let mut dict = PinyinDict::new();
    assert!(dict.open_buffer(blob));
    assert!(dict.valid());
    assert!(dict.verify_checksum());
    assert_eq!(dict.syllable_count(), 418);
    assert_eq!(dict.char_readings('中'), vec!["zhong".to_string()]);
    assert_eq!(dict.word_count(), 4);

    let n1 = dict.trie_step(0, sid_zhong).expect("step zhong");
    let n2 = dict.trie_step(n1, sid_guo).expect("step guo");
    let posts = dict.postings_for(n2);
    assert_eq!(posts.len(), 1);
    assert_eq!(dict.word_text(posts[0] & 0xF_FFFF), "中国");

    assert_eq!(dict.abbr_lookup(key_zg), vec![3u32]);
    let lp = dict.bigram_log_prob(3, 2).expect("bigram 中国->人");
    assert!((lp - (-2.0)).abs() < 1e-4);
    assert_eq!(dict.to_traditional("中国"), "中國");
    assert_eq!(dict.to_simplified("中國"), "中国");
    assert_eq!(dict.lookup_emoji("中国"), vec!["🇨🇳".to_string()]);
    let lat = dict.lookup_latin("github");
    assert_eq!(lat.len(), 1);
    assert_eq!(lat[0].text, "GitHub");

    // Cross-check checked-in data/chinese/zh.dict header & CRC
    let checked_in = fs::read(repo_root().join("data/chinese/zh.dict")).unwrap();
    assert_eq!(&checked_in[0..4], b"SBZH");
    assert_eq!(u32::from_le_bytes(checked_in[4..8].try_into().unwrap()), 1);
    assert_eq!(
        u32::from_le_bytes(checked_in[16..20].try_into().unwrap()),
        util::crc32(&checked_in[24..])
    );
    assert_eq!(
        u32::from_le_bytes(checked_in[20..24].try_into().unwrap()),
        10
    );
    let mut prod = PinyinDict::new();
    assert!(prod.open_buffer(checked_in));
    assert!(prod.verify_checksum());
}

#[test]
fn chinese_tw_variants_jp_shinjitai_trad_only_and_secondary_penalties() {
    // 1. compose_tw_variants: modern Traditional forms + round-trip safety
    // (`着` stays `着`, `公里` stays `公里`).
    let mut st_ch = BTreeMap::from([
        ('吃' as u32, '喫' as u32),
        ('为' as u32, '爲' as u32),
        ('里' as u32, '裏' as u32),
        ('众' as u32, '衆' as u32),
        ('峰' as u32, '峯' as u32),
        ('群' as u32, '羣' as u32),
        ('启' as u32, '啓' as u32),
        ('国' as u32, '國' as u32),
    ]);
    let mut st_ph = BTreeMap::from([
        ("公里".to_string(), "公里".to_string()),
        ("吃面".to_string(), "喫麪".to_string()),
        ("面条".to_string(), "麪條".to_string()),
        ("里面".to_string(), "裏面".to_string()),
        ("为着".to_string(), "爲着".to_string()),
        ("哄抬".to_string(), "哄擡".to_string()),
        ("排泄系统".to_string(), "排泄系統".to_string()),
        ("踊跃发言".to_string(), "踊躍發言".to_string()),
        ("同流合污".to_string(), "同流合污".to_string()),
        ("小儿麻痹症".to_string(), "小兒麻痹症".to_string()),
    ]);
    let tw_ch = BTreeMap::from([
        ('喫' as u32, '吃' as u32),
        ('爲' as u32, '為' as u32),
        ('裏' as u32, '裡' as u32),
        ('衆' as u32, '眾' as u32),
        ('峯' as u32, '峰' as u32),
        ('羣' as u32, '群' as u32),
        ('啓' as u32, '啟' as u32),
        ('麪' as u32, '麵' as u32),
        ('擡' as u32, '抬' as u32),
        ('污' as u32, '汙' as u32),
        ('泄' as u32, '洩' as u32),
        ('踊' as u32, '踴' as u32),
        ('痹' as u32, '痺' as u32),
        ('着' as u32, '著' as u32),
    ]);
    let mut ts_ch = BTreeMap::from([
        ('喫' as u32, '吃' as u32),
        ('爲' as u32, '为' as u32),
        ('為' as u32, '为' as u32),
        ('裏' as u32, '里' as u32),
        ('裡' as u32, '里' as u32),
        ('衆' as u32, '众' as u32),
        ('眾' as u32, '众' as u32),
        ('峯' as u32, '峰' as u32),
        ('羣' as u32, '群' as u32),
        ('啓' as u32, '启' as u32),
        ('啟' as u32, '启' as u32),
        ('麪' as u32, '面' as u32),
        ('麵' as u32, '面' as u32),
        ('汙' as u32, '污' as u32),
        ('洩' as u32, '泄' as u32),
        ('踴' as u32, '踊' as u32),
        ('國' as u32, '国' as u32),
        ('給' as u32, '给' as u32),
        ('乾' as u32, '干' as u32),
        ('後' as u32, '后' as u32),
    ]);

    let st_ch_raw = st_ch.clone();
    chinese::compose_tw_variants(&mut st_ch, &mut st_ph, &tw_ch, &mut ts_ch);

    // Identity mappings removed; archaic forms upgraded to modern Traditional.
    assert!(!st_ch.contains_key(&('吃' as u32)));
    assert!(!st_ch.contains_key(&('峰' as u32)));
    assert!(!st_ch.contains_key(&('群' as u32)));
    assert_eq!(st_ch.get(&('为' as u32)), Some(&('為' as u32)));
    assert_eq!(st_ch.get(&('里' as u32)), Some(&('裡' as u32)));
    assert_eq!(st_ch.get(&('众' as u32)), Some(&('眾' as u32)));
    assert_eq!(st_ch.get(&('启' as u32)), Some(&('啟' as u32)));
    assert_eq!(st_ch.get(&('痹' as u32)), Some(&('痺' as u32)));
    assert_eq!(ts_ch.get(&('痺' as u32)), Some(&('痹' as u32)));
    assert!(!st_ch.contains_key(&('着' as u32)));

    assert_eq!(st_ph.get("公里").map(String::as_str), Some("公里"));
    assert_eq!(st_ph.get("吃面").map(String::as_str), Some("吃麵"));
    assert_eq!(st_ph.get("面条").map(String::as_str), Some("麵條"));
    assert_eq!(st_ph.get("里面").map(String::as_str), Some("裡面"));
    assert_eq!(st_ph.get("为着").map(String::as_str), Some("為着"));
    assert_eq!(st_ph.get("哄抬").map(String::as_str), Some("哄抬"));
    assert_eq!(st_ph.get("排泄系统").map(String::as_str), Some("排泄系統"));
    assert_eq!(st_ph.get("踊跃发言").map(String::as_str), Some("踊躍發言"));
    assert_eq!(st_ph.get("同流合污").map(String::as_str), Some("同流合污"));
    assert_eq!(st_ph["小儿麻痹症"], "小兒麻痺症");

    // 2. strict_jp_shinjitai_chars: excludes valid Simplified chars, catches JP-only Shinjitai.
    let jp_ch = BTreeMap::from([
        ('鐵' as u32, '鉄' as u32),
        ('關' as u32, '関' as u32),
        ('髮' as u32, '髪' as u32),
        ('驛' as u32, '駅' as u32),
        ('國' as u32, '国' as u32),
        ('豫' as u32, '予' as u32),
        ('缺' as u32, '欠' as u32),
        ('戲' as u32, '戯' as u32),
    ]);
    let jp_only = chinese::strict_jp_shinjitai_chars(&jp_ch, &st_ch_raw, &ts_ch);
    for bad in ['鉄', '関', '髪', '駅', '戯'] {
        assert!(jp_only.contains(&(bad as u32)), "missing JP char {bad}");
    }
    for ok in ['国', '予', '欠'] {
        assert!(!jp_only.contains(&(ok as u32)), "valid simp {ok} flagged");
    }

    // 3. strict_traditional_only_chars: catches `給`/`國`, preserves dual-use Simplified `乾`/`里`.
    let trad_only = chinese::strict_traditional_only_chars(&st_ch_raw, &ts_ch);
    assert!(trad_only.contains(&('給' as u32)));
    assert!(trad_only.contains(&('國' as u32)));
    assert!(!trad_only.contains(&('乾' as u32)));
    assert!(!trad_only.contains(&('里' as u32)));

    // 4. single_char_secondary_penalty_q6: 给=ji gets bounded by in-word mass (eff < -11.0),
    // zero-evidence secondaries get buried at 512 (8.0), and standalone 地=de stays exempt.
    let sp_gei = 7.77e-4_f64;
    let pen_gei_ji = chinese::single_char_secondary_penalty_q6(&chinese::SecondaryPenaltyInput {
        reading_idx: 1,
        mass: 1.36e-4,
        best_mass: 1.5 * (4.91e-4 + sp_gei),
        multi_mass: 1.36e-4,
        single_prob: sp_gei,
        tot_single_target: 0.345,
        tot_char_syl_mass: 1.523,
        in_char_ov: true,
        has_corpus: true,
        is_standalone_secondary: false,
    })
    .unwrap();
    let eff_gei_ji = sp_gei.ln() - (pen_gei_ji as f64 / 64.0);
    assert!(
        eff_gei_ji < -11.0,
        "给=ji eff ({eff_gei_ji:.2}) should sit well behind everyday ji chars"
    );

    let pen_zero = chinese::single_char_secondary_penalty_q6(&chinese::SecondaryPenaltyInput {
        reading_idx: 1,
        mass: 0.0,
        best_mass: 1.0e-3,
        multi_mass: 0.0,
        single_prob: 1.0e-3,
        tot_single_target: 0.345,
        tot_char_syl_mass: 1.523,
        in_char_ov: false,
        has_corpus: true,
        is_standalone_secondary: false,
    });
    assert_eq!(pen_zero, Some(512));
    let pen_zero_third =
        chinese::single_char_secondary_penalty_q6(&chinese::SecondaryPenaltyInput {
            reading_idx: 2,
            mass: 0.0,
            best_mass: 1.0e-3,
            multi_mass: 0.0,
            single_prob: 1.0e-3,
            tot_single_target: 0.345,
            tot_char_syl_mass: 1.523,
            in_char_ov: false,
            has_corpus: true,
            is_standalone_secondary: false,
        });
    assert_eq!(pen_zero_third, None);

    let sp_di = 9.7e-4_f64;
    let pen_di_de = chinese::single_char_secondary_penalty_q6(&chinese::SecondaryPenaltyInput {
        reading_idx: 1,
        mass: 0.15 * sp_di,
        best_mass: 1.5 * (6.1e-3 + sp_di),
        multi_mass: 7.7e-6,
        single_prob: sp_di,
        tot_single_target: 0.345,
        tot_char_syl_mass: 1.523,
        in_char_ov: true,
        has_corpus: true,
        is_standalone_secondary: true,
    })
    .unwrap();
    assert!(
        pen_di_de < 320,
        "standalone 地=de penalty ({pen_di_de}) should remain moderate"
    );

    // Normal low-frequency polyphone (e.g. 嚼=jiao, sp below the f_iw saturation threshold)
    // must keep its natural ratio-based penalty rather than getting crushed by the in-word cap.
    let sp_jue = 3.5e-6_f64;
    let pen_jue_jiao = chinese::single_char_secondary_penalty_q6(&chinese::SecondaryPenaltyInput {
        reading_idx: 1,
        mass: 1.4e-6,
        best_mass: 7.0e-6,
        multi_mass: 1.4e-6,
        single_prob: sp_jue,
        tot_single_target: 0.345,
        tot_char_syl_mass: 1.523,
        in_char_ov: false,
        has_corpus: true,
        is_standalone_secondary: false,
    })
    .unwrap();
    assert!(
        pen_jue_jiao <= 115,
        "normal polyphone 嚼=jiao penalty ({pen_jue_jiao}) should stay near -ln(0.2)*64"
    );
}

#[test]
fn chinese_thuocl_normalization_modern_vocab_and_tail_pruning() {
    // 1. load_thuocl_normalized: strips UTF-8 BOM, normalizes each file independently,
    // and caps extreme single-file outliers (`版权`).
    let tmp = temp_test_dir("zh-thuocl-modern");
    let diming_path = tmp.join("THUOCL_diming.txt");
    let law_path = tmp.join("THUOCL_law.txt");
    let chengyu_path = tmp.join("THUOCL_chengyu.txt");

    // Simulate BOM on line 1 (`中国`) plus background words so the per-file cap takes effect.
    let mut diming_lines = vec!["\u{feff}中国\t1932582".to_string()];
    let mut law_lines = vec!["版权\t13204281".to_string(), "证券\t5744085".to_string()];
    let mut chengyu_lines = vec!["坚定不移\t54113".to_string()];
    let sample_chars: Vec<char> =
        "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥"
            .chars()
            .collect();
    for i in 0..400usize {
        let c1 = sample_chars[i % sample_chars.len()];
        let c2 = sample_chars[(i / sample_chars.len()) % sample_chars.len()];
        let c3 = sample_chars[(i * 7 + 3) % sample_chars.len()];
        diming_lines.push(format!("地{c1}{c2}{c3}\t5000"));
        law_lines.push(format!("法{c1}{c2}{c3}\t200000"));
        chengyu_lines.push(format!("成{c1}{c2}{c3}\t1000"));
    }
    fs::write(&diming_path, diming_lines.join("\n")).unwrap();
    fs::write(&law_path, law_lines.join("\n")).unwrap();
    fs::write(&chengyu_path, chengyu_lines.join("\n")).unwrap();

    let (raw, norm) =
        chinese::load_thuocl_normalized(&[diming_path, law_path, chengyu_path]).unwrap();
    assert_eq!(
        raw.get("中国").copied(),
        Some(1_932_582),
        "BOM-prefixed 中国 on line 1 must be parsed"
    );
    let total_norm: f64 = norm.values().sum();
    assert!(
        (total_norm - 1.0).abs() < 1e-6,
        "normalized THUOCL distribution must sum to 1.0, got {total_norm}"
    );
    let p_copyright = norm["版权"];
    let p_idiom = norm["坚定不移"];
    assert!(
        p_copyright < 0.005,
        "per-file capping must prevent 版权 ({p_copyright}) from taking excessive mass"
    );
    assert!(
        (p_copyright / p_idiom) < 2.0,
        "per-file normalization must keep law (版权={p_copyright}) and chengyu (坚定不移={p_idiom}) on comparable scales"
    );

    // 2. load_modern_vocab: parses checked-in modern_vocab.tsv, validates all #961 probes,
    // and rejects malformed rows.
    let (floors, readings) =
        chinese::load_modern_vocab(&repo_root().join("data/chinese/modern_vocab.tsv")).unwrap();
    assert!(
        floors.len() >= 1000,
        "modern_vocab.tsv should contain broad modern coverage, got {}",
        floors.len()
    );
    for probe in [
        "已读",
        "未读",
        "免打扰",
        "语音条",
        "视频号",
        "单休",
        "考公",
        "秋招",
        "春招",
        "仅退款",
        "避坑",
        "平替",
        "网约车司机",
        "打卡地",
        "蒜香排骨",
        "生椰拿铁",
        "冰美式",
        "满减券",
        "后端",
        "插混",
        "纯电",
        "智驾",
        "埋点",
        "灰度发布",
        "蓝绿部署",
        "链路追踪",
        "提测",
        "番剧",
        "社牛",
        "显眼包",
        "情绪价值",
        "吃瓜",
        "踩坑",
        "真香",
        "白嫖",
        "干饭人",
        "松弛感",
        "班味",
        "早八",
        "饭搭子",
        "盒马",
        "得物",
        "霸王茶姬",
        "词库",
        "尾款",
        "双休",
        "代驾",
        "算力",
        "收藏夹",
        "拉黑",
        "调休",
        "顺风车",
        "内卷",
        "破防",
    ] {
        assert!(
            floors.contains_key(probe),
            "modern_vocab.tsv missing #961 probe {probe}"
        );
        assert!(
            readings.contains_key(probe),
            "modern_vocab.tsv missing explicit reading for {probe}"
        );
    }

    let bad_tsv = tmp.join("bad_modern.tsv");
    fs::write(&bad_tsv, "测试\t9\tce shi\n").unwrap();
    assert!(chinese::load_modern_vocab(&bad_tsv).is_err());
    fs::write(&bad_tsv, "测试\t2\tce\n").unwrap();
    assert!(chinese::load_modern_vocab(&bad_tsv).is_err());
    fs::write(&bad_tsv, "测试\t2\tce shi\n测试\t3\tce shi\n").unwrap();
    assert!(
        chinese::load_modern_vocab(&bad_tsv).is_err(),
        "duplicate modern_vocab entry must return an error"
    );
    let _ = fs::remove_dir_all(&tmp);

    // 3. corpus_only_multi_survives: prunes noisy pmi_sfx & typo tail while keeping real words.
    assert!(!chinese::corpus_only_multi_survives(
        "轮作费",
        3,
        3,
        2.336e-10
    ));
    assert!(!chinese::corpus_only_multi_survives(
        "迁坟款",
        3,
        3,
        2.336e-10
    ));
    assert!(!chinese::corpus_only_multi_survives(
        "违章费",
        3,
        3,
        2.336e-10
    ));
    assert!(!chinese::corpus_only_multi_survives(
        "租凭", 2, 19, 1.042e-8
    ));
    assert!(chinese::corpus_only_multi_survives(
        "手抓饼",
        3,
        7,
        2.054e-7
    ));
    assert!(chinese::corpus_only_multi_survives(
        "金意庵",
        3,
        7,
        7.495e-9
    ));
    assert!(chinese::corpus_only_multi_survives("彭侯", 2, 14, 1.499e-8));
    assert!(chinese::corpus_only_multi_survives(
        "中国大陆",
        4,
        75_368,
        1.517e-4
    ));
    assert!(chinese::corpus_only_multi_survives(
        "文物保护单位",
        6,
        35_322,
        3.842e-5
    ));

    // 4. Checked-in data/chinese/zh.dict sanity: de-skewed top-50 and modern probes present.
    let mut prod = PinyinDict::new();
    let checked_in = fs::read(repo_root().join("data/chinese/zh.dict")).unwrap();
    assert!(prod.open_buffer(checked_in));
    assert!(prod.verify_checksum());
    let mut multis: Vec<(i16, String)> = Vec::new();
    let mut seen_probes = std::collections::HashSet::new();
    let probe_set: std::collections::HashSet<&str> = [
        "生椰拿铁",
        "免打扰",
        "仅退款",
        "灰度发布",
        "智驾",
        "霸王茶姬",
        "语音条",
        "视频号",
    ]
    .into_iter()
    .collect();
    for wid in 0..prod.word_count() {
        let text = prod.word_text(wid);
        if text.chars().count() >= 2 {
            if probe_set.contains(text.as_str()) {
                seen_probes.insert(text.clone());
            }
            let q8 = (prod.word_unigram(wid) * 256.0).round() as i16;
            multis.push((q8, text));
        }
    }
    assert_eq!(
        seen_probes.len(),
        probe_set.len(),
        "missing probes in zh.dict: {:?}",
        probe_set
            .iter()
            .filter(|&&p| !seen_probes.contains(p))
            .collect::<Vec<_>>()
    );
    multis.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let top50: std::collections::HashSet<&str> =
        multis.iter().take(50).map(|(_, w)| w.as_str()).collect();
    for skewed in ["版权", "证券", "房地产", "制度"] {
        assert!(
            !top50.contains(skewed),
            "{skewed} must not appear in top-50 multi-char words of zh.dict"
        );
    }
}

#[test]
fn util_zip_and_tar_roundtrip() {
    // 1. Build a 2-entry ZIP (entry 0 stored, entry 1 deflated)
    let payload0 = b"stored-hello-world";
    let payload1 = b"deflated-content-repeated-repeated-repeated-12345";
    let mut def = DeflateEncoder::new(Vec::new(), Compression::default());
    def.write_all(payload1).unwrap();
    let comp1 = def.finish().unwrap();

    let mut zip = Vec::new();
    let mut cd = Vec::new();
    let entries: [(&str, u16, &[u8], &[u8]); 2] = [
        ("a.txt", 0, payload0, payload0),
        ("sub/b.txt", 8, &comp1, payload1),
    ];
    for (name, method, comp, raw) in entries {
        let local_off = zip.len() as u32;
        let crc = util::crc32(raw);
        let nb = name.as_bytes();
        // Local file header
        zip.extend_from_slice(b"PK\x03\x04");
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&method.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(nb);
        zip.extend_from_slice(comp);

        // Central directory entry
        cd.extend_from_slice(b"PK\x01\x02");
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&method.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&local_off.to_le_bytes());
        cd.extend_from_slice(nb);
    }
    let cd_off = zip.len() as u32;
    let cd_len = cd.len() as u32;
    zip.extend_from_slice(&cd);
    zip.extend_from_slice(b"PK\x05\x06");
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());
    zip.extend_from_slice(&2u16.to_le_bytes());
    zip.extend_from_slice(&2u16.to_le_bytes());
    zip.extend_from_slice(&cd_len.to_le_bytes());
    zip.extend_from_slice(&cd_off.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes());

    let (n0, d0) = util::zip_read_entry(&zip, None).unwrap();
    assert_eq!(n0, "a.txt");
    assert_eq!(d0, payload0);
    let (n1, d1) = util::zip_read_entry(&zip, Some("sub/b.txt")).unwrap();
    assert_eq!(n1, "sub/b.txt");
    assert_eq!(d1, payload1);

    // 2. Build a minimal ustar TAR in memory
    let tar_payload = "[数据]\ng 一\n".as_bytes();
    let mut tar = vec![0u8; 512];
    tar[..7].copy_from_slice(b"wbx.txt");
    let size_oct = format!("{:011o}\0", tar_payload.len());
    tar[124..136].copy_from_slice(size_oct.as_bytes());
    tar[156] = b'0';
    tar.extend_from_slice(tar_payload);
    tar.resize(512 + 512 + 1024, 0);
    let extracted = util::tar_extract_member(&tar, "wbx.txt").unwrap();
    assert_eq!(extracted, tar_payload);
}

#[test]
fn en_bench_mt19937_matches_python_random_40_randrange() {
    // Ground-truth vectors from CPython 3 `random.Random(40).randrange(0, n)`
    let cases: &[(u64, u64)] = &[
        (1, 0),
        (2, 1),
        (10, 7),
        (100, 58),
        (1000, 469),
        (65_536, 60_110),
        (100_000, 60_110),
        (1_000_000, 480_883),
        (1_000_000_000, 492_425_202),
    ];
    for &(n, expected) in cases {
        assert_eq!(
            en_dict::python_mt19937_randrange(40, n),
            expected,
            "MT19937 randrange(0, {n}) mismatch"
        );
    }
}

#[test]
fn run_piped_command_handles_large_streaming_io_without_deadlock() {
    // Stream >256 KB (>4x typical 64 KB OS pipe buffer) through a child that flushes every line
    // immediately as it reads stdin, guaranteeing deadlock if stdin/stdout are not handled concurrently.
    let python = ["python3", "python"]
        .into_iter()
        .find(|p| {
            std::process::Command::new(p)
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
        .expect("python3 or python must be available for streaming pipe test");

    let mut payload = Vec::with_capacity(300_000);
    for i in 0..8000 {
        payload.extend_from_slice(format!("word_{i:05}_streaming_line_padding\n").as_bytes());
    }
    assert!(payload.len() > 256 * 1024);

    let mut cmd = std::process::Command::new(python);
    cmd.args([
        "-u",
        "-c",
        "import sys\nfor line in sys.stdin.buffer:\n    sys.stdout.buffer.write(line)\n    sys.stdout.buffer.flush()\n",
    ]);
    let out = en_dict::run_piped_command(&mut cmd, payload.clone())
        .expect("streaming piped command must not deadlock");
    assert_eq!(out.stdout, payload);
}
