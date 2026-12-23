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

fn assert_no_multichar_after_single_char_prefix(input: &str, cands: &[DecodedCandidate]) {
    let n = input.len();
    let mut first_single_prefix: Option<(usize, &str)> = None;
    for (idx, c) in cands.iter().enumerate() {
        let len = c.text.chars().count();
        let is_prefix = c.raw_end < n;
        if is_prefix && len == 1 && first_single_prefix.is_none() {
            first_single_prefix = Some((idx, c.text.as_str()));
        } else if len > 1 {
            if let Some((s_idx, s_txt)) = first_single_prefix {
                panic!(
                    "input `{input}` emitted multi-char candidate #{idx} `{}` (len={len}, end={}) \
                     after 1-char prefix #{s_idx} `{s_txt}`\nfull list: {:?}",
                    c.text,
                    c.raw_end,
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
fn c4_separable_vo_allowlist_is_strictly_sorted_and_unique() {
    let src = include_str!("../src/lattice/nine_key/segment.rs");
    let start = src
        .find("const SEPARABLE_VO_COMPOUNDS: &[&str] = &[")
        .expect("missing SEPARABLE_VO_COMPOUNDS in nine_key/segment.rs");
    let rest = &src[start..];
    let body_start = rest.find("&[").unwrap() + 2;
    let body_end = rest[body_start..].find("];").unwrap() + body_start;
    let body = &rest[body_start..body_end];

    let mut entries: Vec<&str> = Vec::new();
    let mut cursor = body;
    while let Some(open) = cursor.find('"') {
        let after_open = &cursor[open + 1..];
        let close = after_open.find('"').expect("unterminated string literal");
        entries.push(&after_open[..close]);
        cursor = &after_open[close + 1..];
    }
    assert!(
        entries.len() >= 250,
        "unexpectedly small SEPARABLE_VO_COMPOUNDS: {}",
        entries.len()
    );
    assert!(
        entries.windows(2).all(|w| w[0] < w[1]),
        "SEPARABLE_VO_COMPOUNDS must be strictly sorted and unique for binary_search"
    );
    for required in ["洗澡", "睡觉", "回家", "劈腿", "订位"] {
        assert!(
            entries.binary_search(&required).is_ok(),
            "missing required separable VO `{required}`"
        );
    }
    for removed in [
        "手术", "演出", "评论", "投诉", "装修", "旅游", "感冒", "汇报", "关注", "收藏", "转发",
        "重启", "体检",
    ] {
        assert!(
            entries.binary_search(&removed).is_err(),
            "non-separable `{removed}` must not be in SEPARABLE_VO_COMPOUNDS"
        );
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
        ("huigejia", "回个家", &[]),
        ("pigetui", "劈个腿", &[]),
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

    // `订个位` shares digits with real dict phrase `定格为`, so `订个位` should rank in top 3.
    let ding = lat.decode_nine_key(
        &to_nine_key_digits("dinggewei"),
        &[],
        None,
        12,
        false,
        u32::MAX,
    );
    let ding_texts: Vec<&str> = ding.candidates.iter().map(|c| c.text.as_str()).collect();
    assert!(
        ding_texts.iter().take(3).any(|&t| t == "订个位"),
        "expected `订个位` in top 3 for `dinggewei`, got {:?}",
        ding_texts
    );

    // Removed non-separable compounds must not produce junk `X个Y` splits.
    for (py, bad) in [
        ("shougeshu", "手个术"),
        ("zhuangexiu", "装个修"),
        ("lvgeyou", "旅个游"),
        ("tigejian", "体个检"),
        ("pinggelun", "评个论"),
        ("guangezhu", "关个注"),
    ] {
        let digits = to_nine_key_digits(py);
        let res = lat.decode_nine_key(&digits, &[], None, 24, false, u32::MAX);
        let texts: Vec<&str> = res.candidates.iter().map(|c| c.text.as_str()).collect();
        assert!(
            !texts.contains(&bad),
            "`{py}` (`{digits}`) must not generate `{bad}`, got {:?}",
            &texts[..texts.len().min(10)]
        );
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
fn c5_preserves_full_span_multichar_words_when_single_char_leads() {
    let lat = load_real_lattice();

    // Full-span multi-char exact/abbr words must never be dropped just because a 1-char
    // full-span word ranks first on the same digit sequence.
    let cases: &[(&str, &str)] = &[
        ("6464", "秘密"),
        ("8826", "图案"),
        ("74664", "亲密"),
        ("9468", "子女"),
        ("9468", "字母"),
        ("3826", "赌博"),
        ("8426", "提案"),
        ("9426", "西安"),
        ("96", "我们"),
        ("9466", "新年"),
        ("9466", "印尼"),
    ];
    for &(digits, want) in cases {
        let res = lat.decode_nine_key(digits, &[], None, 64, false, u32::MAX);
        let texts: Vec<&str> = res.candidates.iter().map(|c| c.text.as_str()).collect();
        assert!(
            texts.contains(&want),
            "9-key `{digits}` must preserve full-span multi-char `{want}`, got {:?}",
            &texts[..texts.len().min(30)]
        );
        assert_no_multichar_after_single_char_prefix(digits, &res.candidates);
        assert_prefixes_monotonic_descending(digits, &res.candidates);
    }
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
        assert_no_multichar_after_single_char_prefix(digits, &res.candidates);
        assert_prefixes_monotonic_descending(digits, &res.candidates);
    }

    // Deferred 5+ syllable sentence alternatives must be retained before 1-char prefixes (never
    // appended after 1-char prefixes and never discarded).
    let long = lat.decode_nine_key("2374496924329463", &[], None, 64, false, u32::MAX);
    let full_sent_count = long
        .candidates
        .iter()
        .filter(|c| c.raw_end == 16 && c.sentence)
        .count();
    assert!(
        full_sent_count > 4,
        "expected deferred 5+-syl sentence alternatives to be retained before 1-char prefixes, \
         got only {full_sent_count}"
    );
    assert_no_multichar_after_single_char_prefix("2374496924329463", &long.candidates);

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
        let mut saw_single_prefix = false;
        for c in &cands {
            // Skip inserted emoji candidates when checking Han candidate lengths.
            if !c.text.chars().all(sebtype_pinyin::is_han) {
                continue;
            }
            let len = c.text.chars().count();
            if c.partial && len == 1 {
                saw_single_prefix = true;
            } else if saw_single_prefix && len > 1 {
                panic!(
                    "PinyinEngine 9-key `{digits}` emitted multi-char `{}` after 1-char prefix",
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
    let top16: Vec<&str> = res
        .candidates
        .iter()
        .take(16)
        .map(|c| c.text.as_str())
        .collect();

    assert!(
        !page1.contains(&"想") && !page1.contains(&"向"),
        "9426 must not let 5-digit `xiang` (`想`/`向`) hijack Page 1, got {:?}",
        page1
    );
    for expected in ["小", "先", "线", "站", "找", "现"] {
        assert!(
            page1.contains(&expected),
            "9426 Page 1 should contain exact 4-digit syllable `{expected}`, got {:?}",
            page1
        );
    }
    assert!(
        top16.contains(&"笑"),
        "9426 top 16 should contain exact 4-digit syllable `笑`, got {:?}",
        top16
    );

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

    // Long input (> 8 digits) with no exact syllable match at unlocked_start must still preserve
    // fallback single-digit initials consistent with segment.rs.
    let long_fb = lat.decode_nine_key("777777777", &[], None, 12, false, u32::MAX);
    let fb_sb: Vec<&str> = long_fb.sidebar.iter().map(|e| e.text.as_str()).collect();
    for init in ["p", "q", "r", "s"] {
        assert!(
            fb_sb.contains(&init),
            "long input `777777777` with no exact syllable should preserve fallback initial \
             `{init}`, got {:?}",
            fb_sb
        );
    }
}

#[test]
fn live_trial_6_nine_key_no_post_prefix_sentences_late_abbrs_or_invalid_stems() {
    let lat = load_real_lattice();

    // 6a: Long sentences emit ALL retained full-span sentences BEFORE any partial prefix
    // (zero 2-char -> 5/6/7-char length jumps).
    let long_digits = [
        "2374496924329463",
        "642443265362",
        "5468426842674436426",
        "346443986",
    ];
    for digits in long_digits {
        let res = lat.decode_nine_key(digits, &[], None, 80, false, u32::MAX);
        let mut prev_len = usize::MAX;
        for (i, c) in res.candidates.iter().enumerate() {
            let len = c.text.chars().count();
            assert!(
                len <= prev_len,
                "9-key `{digits}` length jumped at #{i} `{}` (len={len} > prev={prev_len})",
                c.text
            );
            prev_len = len;
        }
    }

    // 6b: Short inputs keep top natural words intact and never dump 3/4-char abbrs after rare
    // 1-char glyphs (`䃔` -> `少女漫画`, `猯` -> `天庭饱满`).
    let qiong = lat.decode_nine_key("74664", &[], None, 80, false, u32::MAX);
    let q_texts: Vec<&str> = qiong.candidates.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(q_texts[0], "穷", "74664: {:?}", &q_texts[..10]);
    assert!(
        q_texts.iter().take(6).any(|&t| t == "亲密"),
        "74664 missing 亲密 on Page 1: {:?}",
        &q_texts[..10]
    );
    for bad in ["少女漫画", "少年漫画", "什么你"] {
        assert!(
            !q_texts.contains(&bad),
            "74664 leaked late 3/4-char abbr `{bad}`: {:?}",
            &q_texts[..q_texts.len().min(70)]
        );
    }

    let tuan = lat.decode_nine_key("8826", &[], None, 80, false, u32::MAX);
    let t_texts: Vec<&str> = tuan.candidates.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(t_texts[0], "团", "8826: {:?}", &t_texts[..10]);
    assert!(
        t_texts.iter().take(6).any(|&t| t == "图案"),
        "8826 missing 图案 on Page 1: {:?}",
        &t_texts[..10]
    );
    assert!(
        !t_texts.contains(&"天庭饱满"),
        "8826 leaked late 4-char abbr 天庭饱满"
    );

    // 6c: Sidebar never leaks invalid non-syllable stems when complete syllables exist, while
    // preserving real initials (`b`, `c`) on 9+ digit inputs (`224348664`).
    let stem_cases: &[(&str, &[&str])] = &[
        ("94664486", &["zhon", "xion", "zho", "xio"]),
        ("346443986", &["din"]),
        ("8826", &["tua"]),
        ("74664", &["qion", "qio"]),
    ];
    for &(digits, banned) in stem_cases {
        let res = lat.decode_nine_key(digits, &[], None, 20, false, u32::MAX);
        let sb: Vec<&str> = res.sidebar.iter().map(|e| e.text.as_str()).collect();
        for &bad in banned {
            assert!(
                !sb.contains(&bad),
                "9-key `{digits}` sidebar leaked invalid stem `{bad}`: {sb:?}"
            );
        }
    }

    let long_init = lat.decode_nine_key("224348664", &[], None, 20, false, u32::MAX);
    let long_sb: Vec<&str> = long_init.sidebar.iter().map(|e| e.text.as_str()).collect();
    for init in ["b", "c"] {
        assert!(
            long_sb.contains(&init),
            "9-key `224348664` sidebar dropped real initial `{init}`: {long_sb:?}"
        );
    }

    // 6d: Common single-char head cap (24) keeps everyday single chars reachable without burying
    // them behind 2-char abbreviations (`54`: 几/技/继/历, `94`: 洗, `98`: 吴).
    let d54 = lat.decode_nine_key("54", &[], None, 40, false, u32::MAX);
    let t54: Vec<&str> = d54.candidates.iter().map(|c| c.text.as_str()).collect();
    for ch in ["几", "技", "继", "历"] {
        let pos = t54.iter().position(|&t| t == ch).expect(ch);
        assert!(
            pos < 30,
            "9-key `54` buried `{ch}` at #{pos}: {:?}",
            &t54[..30]
        );
    }
    let d94 = lat.decode_nine_key("94", &[], None, 40, false, u32::MAX);
    let t94: Vec<&str> = d94.candidates.iter().map(|c| c.text.as_str()).collect();
    let xi_pos = t94.iter().position(|&t| t == "洗").expect("洗");
    assert!(
        xi_pos < 30,
        "9-key `94` buried `洗` at #{xi_pos}: {:?}",
        &t94[..30]
    );
    let d98 = lat.decode_nine_key("98", &[], None, 40, false, u32::MAX);
    let t98: Vec<&str> = d98.candidates.iter().map(|c| c.text.as_str()).collect();
    let wu_pos = t98.iter().position(|&t| t == "吴").expect("吴");
    assert!(
        wu_pos < 30,
        "9-key `98` buried `吴` at #{wu_pos}: {:?}",
        &t98[..30]
    );
}
