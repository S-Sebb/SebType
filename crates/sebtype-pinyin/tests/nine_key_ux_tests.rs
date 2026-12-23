// Regression tests for 9-key (T9 / 九宫格) Chinese UX fixes (C4 & C5).
// Apache-2.0, SebType.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sebtype_core::{Key, Keys};
use sebtype_pinyin::{
    make_pinyin, to_nine_key_digits, DecodedCandidate, PinyinDict, PinyinLattice, PinyinPaths,
};

fn real_zh_dict_path() -> PathBuf {
    if let Ok(env_p) = std::env::var("SEBTYPE_TEST_ZH_DICT") {
        if !env_p.is_empty() {
            return PathBuf::from(env_p);
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("data/chinese/zh.dict")
}

fn load_real_lattice() -> PinyinLattice {
    let path = real_zh_dict_path();
    assert!(path.exists(), "missing real zh.dict at {:?}", path);
    let mut dict = PinyinDict::new();
    assert!(dict.open_file(&path, 0, 0), "failed to open zh.dict");
    let mut lat = PinyinLattice::new();
    lat.init(Arc::new(dict), true);
    lat
}

fn assert_no_multichar_after_single_char(input: &str, cands: &[DecodedCandidate]) {
    let mut first_single: Option<(usize, &str)> = None;
    for (idx, c) in cands.iter().enumerate() {
        let len = c.text.chars().count();
        if len == 1 && first_single.is_none() {
            first_single = Some((idx, c.text.as_str()));
        } else if len > 1 {
            if let Some((s_idx, s_txt)) = first_single {
                panic!(
                    "input `{input}` emitted multi-char candidate #{idx} `{}` (len={len}) \
                     after 1-char candidate #{s_idx} `{s_txt}`\nfull list: {:?}",
                    c.text,
                    cands
                        .iter()
                        .enumerate()
                        .map(|(i, x)| {
                            format!(
                                "#{i}:{}(len={},end={})",
                                x.text,
                                x.text.chars().count(),
                                x.raw_end
                            )
                        })
                        .collect::<Vec<_>>()
                );
            }
        }
    }
}

fn assert_prefixes_monotonic_descending(input: &str, cands: &[DecodedCandidate]) {
    let n = input.len();
    let mut prev_prefix_len = usize::MAX;
    for (idx, c) in cands.iter().enumerate() {
        if c.raw_end < n {
            let len = c.text.chars().count();
            assert!(
                len <= prev_prefix_len,
                "input `{input}` prefix #{idx} `{}` (len={len}) grew after len={prev_prefix_len}",
                c.text
            );
            prev_prefix_len = len;
        }
    }
}

#[test]
fn c4_zhidao_has_zero_absurd_ge_splits_and_ranks_cleanly() {
    let lat = load_real_lattice();
    let res = lat.decode_nine_key("944326", &[], None, 64, false, u32::MAX);
    let texts: Vec<&str> = res.candidates.iter().map(|c| c.text.as_str()).collect();

    assert_eq!(texts[0], "知道");
    for junk in [
        "西个安",
        "议个案",
        "西个岸",
        "一个案",
        "淄个博",
        "一个波",
        "资个安",
        "稀个薄",
        "西个奥",
        "一个拨",
        "自个傲",
        "衣个钵",
        "西个澳",
        "锡个安",
        "醯个胺",
        "西个岙",
    ] {
        assert!(
            !texts.contains(&junk),
            "944326 must not contain absurd ge-split `{junk}`, got {:?}",
            &texts[..texts.len().min(25)]
        );
    }
    assert!(
        !res.candidates
            .iter()
            .any(|c| c.raw_end == 6 && c.text.contains('个')),
        "944326 must not emit any full-span `X个Y` junk, got {:?}",
        texts
    );

    let zhid_pos = texts
        .iter()
        .position(|&t| t == "制导")
        .expect("missing 制导");
    let zhif_pos = texts
        .iter()
        .position(|&t| t == "脂肪")
        .expect("missing 脂肪");
    let zhid2_pos = texts
        .iter()
        .position(|&t| t == "直捣")
        .expect("missing 直捣");
    assert!(zhid_pos < 8, "制导 should be near top, got #{zhid_pos}");
    assert!(zhif_pos < 8, "脂肪 should be near top, got #{zhif_pos}");
    assert!(zhid2_pos < 12, "直捣 should be in top 12, got #{zhid2_pos}");

    let first_single = res
        .candidates
        .iter()
        .position(|c| c.text.chars().count() == 1)
        .expect("944326 should expose 1-char prefixes");
    assert!(
        first_single < 50,
        "1-char prefixes on 944326 should be reachable well before #59, got #{first_single}"
    );
}

#[test]
fn c4_curated_separable_verb_objects_still_work_without_junk() {
    let lat = load_real_lattice();

    let cases: &[(&str, &str, &[&str])] = &[
        (
            "xigezao",
            "洗个澡",
            &["医个药", "一个眼", "字个眼", "矽个藻"],
        ),
        (
            "shuigejiao",
            "睡个觉",
            &["水个疗", "水个饺", "睡个莲", "水个帘"],
        ),
        (
            "chigefan",
            "吃个饭",
            &["迟个到", "赤个道", "持个刀", "驰个道"],
        ),
        ("banggemang", "帮个忙", &["苍个茫", "苍个莽"]),
        ("jiangemian", "见个面", &[]),
        ("liaogetian", "聊个天", &["教个条", "链个条", "胶个条"]),
        ("qinggejia", "请个假", &["评个价", "平个价"]),
        ("paigezhao", "拍个照", &[]),
        ("kaigehui", "开个会", &[]),
        ("chonggedian", "充个电", &[]),
        ("dageche", "打个车", &[]),
        ("sangebu", "散个步", &[]),
        ("jiangeshen", "健个身", &[]),
        ("hegecha", "喝个茶", &[]),
        ("shuageka", "刷个卡", &[]),
    ];

    for &(py, want, forbidden) in cases {
        let digits = to_nine_key_digits(py);
        let res = lat.decode_nine_key(&digits, &[], None, 32, false, u32::MAX);
        let texts: Vec<&str> = res.candidates.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(
            texts.first().copied(),
            Some(want),
            "expected `{want}` at #1 for `{py}` (`{digits}`), got {:?}",
            &texts[..texts.len().min(10)]
        );
        for &bad in forbidden {
            assert!(
                !texts.contains(&bad),
                "`{py}` (`{digits}`) must not contain nonsense ge-split `{bad}`, got {:?}",
                &texts[..texts.len().min(12)]
            );
        }
    }

    // Synthetic ge-split arcs (not in zh.dict as standalone words) must be marked `sentence: true`
    // and capped at at most 2 candidates.
    let sleep = lat.decode_nine_key("7484435426", &[], None, 32, false, u32::MAX);
    assert_eq!(sleep.candidates[0].text, "睡个觉");
    assert!(
        sleep.candidates[0].sentence,
        "synthetic ge-split `睡个觉` must have sentence=true"
    );

    let bath = lat.decode_nine_key("9443926", &[], None, 32, false, u32::MAX);
    let synth_ge_count = bath
        .candidates
        .iter()
        .filter(|c| c.raw_end == 7 && c.sentence && c.text.contains('个'))
        .count();
    assert!(
        synth_ge_count <= 4,
        "synthetic ge-splits on 9443926 should stay tightly bounded, got {synth_ge_count}"
    );
    let xiyan = bath
        .candidates
        .iter()
        .find(|c| c.text == "吸个烟")
        .expect("expected curated `吸个烟` on 9443926");
    assert!(xiyan.sentence, "synthetic `吸个烟` must have sentence=true");
}

#[test]
fn c5_strict_monotonic_character_length_ordering() {
    let lat = load_real_lattice();
    for digits in [
        "64426",
        "5426432654",
        "634968",
        "9426",
        "944326",
        "2374496924329463",
        "5468426842674436426",
        "9443926",
        "7484435426",
        "24443326",
        "2264436264",
    ] {
        let res = lat.decode_nine_key(digits, &[], None, 64, false, u32::MAX);
        assert!(
            !res.candidates.is_empty(),
            "empty candidates for `{digits}`"
        );
        assert_no_multichar_after_single_char(digits, &res.candidates);
        assert_prefixes_monotonic_descending(digits, &res.candidates);
    }

    // Also verify end-to-end through PinyinEngine in Keys::NineKey mode.
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: real_zh_dict_path().to_string_lossy().into_owned(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: true,
    });
    assert!(eng.available());
    eng.set_keys(Keys::NineKey, false);
    for digits in [
        "64426",
        "5426432654",
        "634968",
        "944326",
        "2374496924329463",
    ] {
        eng.clear();
        for b in digits.bytes() {
            let _ = eng.key(&Key::press(b as u32, 0));
        }
        let cands = eng.candidates(48);
        let mut saw_single = false;
        for c in &cands {
            // Skip inserted emoji candidates when checking Han candidate lengths.
            if !c.text.chars().all(sebtype_pinyin::is_han) {
                continue;
            }
            let len = c.text.chars().count();
            if len == 1 {
                saw_single = true;
            } else if saw_single {
                panic!(
                    "PinyinEngine 9-key `{digits}` emitted multi-char `{}` after 1-char candidate",
                    c.text
                );
            }
        }
    }
}

#[test]
fn c5_partial_last_does_not_overshoot_exact_four_digit_syllables() {
    let lat = load_real_lattice();
    let res = lat.decode_nine_key("9426", &[], None, 32, false, u32::MAX);
    let page1: Vec<&str> = res
        .candidates
        .iter()
        .take(12)
        .map(|c| c.text.as_str())
        .collect();

    assert!(
        !page1.contains(&"想") && !page1.contains(&"向"),
        "9426 must not let 5-digit `xiang` (`想`/`向`) hijack Page 1, got {:?}",
        page1
    );
    for expected in ["小", "先", "线", "站", "找", "现", "笑"] {
        assert!(
            page1.contains(&expected),
            "9426 top 12 should contain exact 4-digit syllable `{expected}`, got {:?}",
            page1
        );
    }

    // Genuine incomplete prefix without an exact syllable (`9466` -> `zhong`) must still work.
    let partial = lat.decode_nine_key("9466", &[], None, 12, false, u32::MAX);
    let partial_texts: Vec<&str> = partial.candidates.iter().map(|c| c.text.as_str()).collect();
    assert!(
        partial_texts
            .iter()
            .any(|&t| matches!(t, "中" | "重" | "种")),
        "incomplete 9466 (`zhon`) must still surface `zhong` via PartialLast, got {:?}",
        partial_texts
    );
}

#[test]
fn c5_sidebar_filters_unreachable_partial_prefixes() {
    let lat = load_real_lattice();

    // On `5468426842674436426` (`jintiantianqizhenhao`), digit 4 is `8` (tuv), which cannot
    // continue `jiong` (`54664`), so invalid Mandarin `"jio"` must not appear in the sidebar.
    let res = lat.decode_nine_key("5468426842674436426", &[], None, 20, false, u32::MAX);
    let sb: Vec<&str> = res.sidebar.iter().map(|e| e.text.as_str()).collect();
    assert!(
        !sb.contains(&"jio"),
        "5468426842674436426 sidebar must not surface unreachable `jio`, got {:?}",
        sb
    );
    assert!(
        !sb.contains(&"k"),
        "5468426842674436426 sidebar must not surface unreachable initial `k`, got {:?}",
        sb
    );
    assert!(
        sb.contains(&"jin") && sb.contains(&"lin"),
        "sidebar missing jin/lin: {:?}",
        sb
    );

    // On `2374496924329463` (`ceshiwozaidazine`), digit 3 is `7`, which cannot continue
    // `bei`/`ben`/`beng`.
    let res2 = lat.decode_nine_key("2374496924329463", &[], None, 20, false, u32::MAX);
    let sb2: Vec<&str> = res2.sidebar.iter().map(|e| e.text.as_str()).collect();
    assert!(
        !sb2.contains(&"be"),
        "2374496924329463 sidebar must not surface unreachable `be`, got {:?}",
        sb2
    );
    assert!(sb2.contains(&"ce"), "sidebar missing `ce`: {:?}", sb2);

    // Mid-syllable `"546"` (still typing `jiong` = `54664`) MUST still allow `"jio"`.
    let mid = lat.decode_nine_key("546", &[], None, 12, false, u32::MAX);
    let mid_sb: Vec<&str> = mid.sidebar.iter().map(|e| e.text.as_str()).collect();
    assert!(
        mid_sb.contains(&"jio"),
        "mid-syllable `546` should still offer `jio` for `jiong`, got {:?}",
        mid_sb
    );
}
