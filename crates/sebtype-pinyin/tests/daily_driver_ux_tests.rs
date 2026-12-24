// Regression tests for the Chinese Daily-Driver UX Polish Pass covering
// C1, C2, C3, QWERTY C4, H1, H2, H3, H4, H5, M1, M2, M3, M4, M5, and M6.
// Apache-2.0, SebType.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sebtype_core::{fuzzy, Engine, Key, KeyRect, Layout, Settings};
use sebtype_pinyin::{make_pinyin, with_chinese_model, ChineseModelPaths, PinyinPaths};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sebtype_zh_ux_{}_{}_{}",
            tag,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }

    fn str(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn repo_file(rel: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
        .to_string_lossy()
        .into_owned()
}

fn zh_dict() -> String {
    if let Ok(p) = std::env::var("SEBTYPE_TEST_ZH_DICT") {
        if !p.is_empty() {
            return p;
        }
    }
    repo_file("data/chinese/zh.dict")
}

fn zh_model() -> String {
    if let Ok(p) = std::env::var("SEBTYPE_TEST_ZH_MODEL") {
        if !p.is_empty() {
            return p;
        }
    }
    repo_file("engines/sebtype-lm/chinese.sblm")
}

fn make_qwerty_layout() -> Layout {
    const ROWS: [&[u8]; 3] = [b"qwertyuiop", b"asdfghjkl", b"zxcvbnm"];
    const INDENT: [i32; 3] = [0, 54, 162];
    const W: i32 = 108;
    const H: i32 = 160;
    let mut keys = Vec::new();
    for (r, row) in ROWS.iter().enumerate() {
        for (i, &b) in row.iter().enumerate() {
            keys.push(KeyRect {
                code: b as u32,
                x: INDENT[r] + (i as i32) * W,
                y: (r as i32) * H,
                width: W,
                height: H,
            });
        }
    }
    Layout {
        width: 1080,
        height: 480,
        keys,
    }
}

fn key_center(layout: &Layout, ch: u8) -> (i32, i32) {
    let kr = layout
        .keys
        .iter()
        .find(|k| k.code == ch as u32)
        .expect("missing key in layout");
    (kr.x + kr.width / 2, kr.y + kr.height / 2)
}

fn press_at(eng: &mut dyn Engine, ch: u8, x: i32, y: i32) {
    let mut k = Key::press(ch as u32, 0);
    k.x = x;
    k.y = y;
    eng.key(&k);
}

fn make_engine(tag: &str, touch: bool, emoji: bool, fuzzy_mask: u16) -> (Box<dyn Engine>, TempDir) {
    let tmp = TempDir::new(tag);
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch,
    });
    assert!(base.available());
    let s = Settings {
        page_size: 6,
        emoji: Some(emoji),
        fuzzy_pinyin: fuzzy_mask,
        ..Settings::default()
    };
    base.apply_settings(&s, true);

    let zh_paths = ChineseModelPaths {
        model: zh_model(),
        threads: 1,
        synchronous: true,
        next_words: touch,
        ..Default::default()
    };
    let mut eng = with_chinese_model(base, zh_paths, None);
    if touch {
        eng.set_layout(&make_qwerty_layout());
    }
    (eng, tmp)
}

fn query(eng: &mut dyn Engine, input: &str, max: i32) -> Vec<String> {
    eng.clear();
    eng.set_context("", "", false);
    for b in input.bytes() {
        let _ = eng.key(&Key::press(b as u32, 0));
    }
    eng.candidates(max).into_iter().map(|c| c.text).collect()
}

fn is_emoji_text(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c)) && !s.is_ascii()
}

#[test]
fn c1_no_extra_char_abbr_hallucinations_on_exact_sentences() {
    let (mut touch, _t1) = make_engine("c1_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("c1_pc", false, false, 0);

    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let ceshi = query(eng, "ceshiwozaidazine", 6);
        assert_eq!(ceshi[0], "测试我在打字呢", "{label}: {ceshi:?}");
        for bad in ["测试我在大字女儿", "测试我在大字哪儿", "测试我在打字女儿"]
        {
            assert!(
                !ceshi.iter().any(|c| c == bad),
                "{label} C1 leak {bad}: {ceshi:?}"
            );
        }

        let shouji = query(eng, "gangcaishoujikale", 6);
        assert_eq!(shouji[0], "刚才手机卡了", "{label}: {shouji:?}");
        assert!(
            !shouji.iter().any(|c| c == "刚才手机可爱了"),
            "{label} C1 leak 可爱: {shouji:?}"
        );

        let chifa = query(eng, "woxiangchifa", 6);
        assert!(
            !chifa.iter().any(|c| c == "我想吃方案" || c == "我想吃法案"),
            "{label} C1 leak 方案/法案: {chifa:?}"
        );

        let tianqi_he = query(eng, "jintiantianqihe", 6);
        for bad in ["今天天气花儿", "今天天气活儿", "今天天气孩儿"] {
            assert!(
                !tianqi_he.iter().any(|c| c == bad),
                "{label} C1 leak {bad}: {tianqi_he:?}"
            );
        }

        let tianqi_ha = query(eng, "jintiantianqihenha", 6);
        for bad in ["今天天气很黑暗", "今天天气很海岸", "今天天气很胡安"] {
            assert!(
                !tianqi_ha.iter().any(|c| c == bad),
                "{label} C1 leak {bad}: {tianqi_ha:?}"
            );
        }

        let buha = query(eng, "buha", 6);
        assert!(
            !buha.iter().any(|c| c == "不黑暗"),
            "{label} C1 leak 不黑暗: {buha:?}"
        );
    }
}

#[test]
fn c2_m5_m6_no_progressive_erhua_or_fuzzy_abbr_clutter() {
    let (mut touch, _t1) = make_engine("c2_m5", true, false, 0);

    for inp in ["woxiangc", "woxiangch", "woxiangchif"] {
        let p1 = query(&mut *touch, inp, 6);
        for bad in ["玩偶", "围殴", "王鸥", "薇欧"] {
            assert!(
                !p1.iter().any(|c| c == bad),
                "C2 abbr leak {bad} on {inp}: {p1:?}"
            );
        }
    }

    for inp in ["ceshiw", "ceshiwoz", "ceshiwozaid", "ceshiwozaidaz"] {
        let p1 = query(&mut *touch, inp, 6);
        for bad in ["尺蛾属", "蔡鄂生", "陈恩硕", "齿鳄属"] {
            assert!(
                !p1.iter().any(|c| c == bad),
                "C2 abbr leak {bad} on {inp}: {p1:?}"
            );
        }
    }

    // M5: `yidianr` must not dump unaligned `yi di` words (`异地`/`一滴`/`伊迪`) before `以`/`一`.
    let yd = query(&mut *touch, "yidianr", 32);
    assert_eq!(yd[0], "一点儿", "{yd:?}");
    for bad in ["异地", "一滴", "伊迪", "易地"] {
        assert!(
            !yd.iter().any(|c| c == bad),
            "M5 unaligned prefix leak {bad} on yidianr: {yd:?}"
        );
    }

    // M6: Fuzzy ON `senme`/`penyou` must not leak abbr prefixes (`生名额`/`事儿`/`数额`/`十二`/`平儿`).
    let (mut fuzzy_eng, _t2) = make_engine("m6_fuzzy", true, true, fuzzy::ALL);
    let senme = query(&mut *fuzzy_eng, "senme", 6);
    assert_eq!(senme[0], "什么", "{senme:?}");
    for bad in ["生名额", "事儿", "数额", "十二"] {
        assert!(
            !senme.iter().any(|c| c == bad),
            "M6 fuzzy abbr leak {bad} on senme: {senme:?}"
        );
    }
    let penyou = query(&mut *fuzzy_eng, "penyou", 6);
    assert_eq!(penyou[0], "朋友", "{penyou:?}");
    assert!(
        !penyou.iter().any(|c| c == "平儿"),
        "M6 fuzzy abbr leak 平儿 on penyou: {penyou:?}"
    );
}

#[test]
fn c3_pc_mode_no_speculative_hallucinations_and_preserves_typos() {
    let (mut pc, _t) = make_engine("c3_pc", false, false, 0);

    let chifan = query(&mut *pc, "woxiangchifan", 6);
    assert_eq!(chifan[0], "我想吃饭", "{chifan:?}");
    assert!(
        !chifan.iter().any(|c| c == "我想吃饭呢"),
        "C3 extra-char leak on PC woxiangchifan: {chifan:?}"
    );

    let tianqi = query(&mut *pc, "jintiantianqihenhao", 6);
    assert_eq!(tianqi[0], "今天天气很好", "{tianqi:?}");
    for bad in ["今天天气很好啊", "今天天气真好"] {
        assert!(
            !tianqi.iter().any(|c| c == bad),
            "C3 leak {bad} on PC jintiantianqihenhao: {tianqi:?}"
        );
    }

    let cases: &[(&str, &str, &[&str])] = &[
        ("pingan", "平安", &["平凡"]),
        ("yinggai", "应该", &["因该", "因改"]),
        ("tuijian", "推荐", &["体检"]),
        ("fangan", "方案", &["方言"]),
        ("lianai", "恋爱", &["连载"]),
        ("nihao", "你好", &["您好", "你还"]),
    ];
    for &(inp, expect0, banned) in cases {
        let p1 = query(&mut *pc, inp, 6);
        assert_eq!(p1[0], expect0, "PC {inp}: {p1:?}");
        for &bad in banned {
            assert!(
                !p1.iter().any(|c| c == bad),
                "C3 speculative misread {bad} on PC {inp}: {p1:?}"
            );
        }
    }

    // Genuine PC typo recovery must still work when exact parse is missing or obscure.
    let jinyian = query(&mut *pc, "jinyian", 6);
    assert_eq!(jinyian[0], "今天", "PC typo jinyian: {jinyian:?}");
    let xianzia = query(&mut *pc, "xianzia", 6);
    assert_eq!(xianzia[0], "现在", "PC typo xianzia: {xianzia:?}");
}

#[test]
fn qwerty_c4_ge_split_uses_separable_vo_allowlist() {
    let (mut touch, _t1) = make_engine("qwerty_c4_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("qwerty_c4_pc", false, false, 0);

    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let xigean = query(eng, "xigean", 12);
        for bad in ["西个岸", "西个安", "醯个胺", "锡个安", "希个安"] {
            assert!(
                !xigean.iter().any(|c| c == bad),
                "{label} QWERTY C4 nonsense ge-split {bad} on xigean: {xigean:?}"
            );
        }

        let valid_vo = [
            ("xigezao", "洗个澡"),
            ("shuigejiao", "睡个觉"),
            ("chigefan", "吃个饭"),
            ("xigeshou", "洗个手"),
            ("daogeshui", "倒个水"),
            ("suogemen", "锁个门"),
            ("hegeying", "合个影"),
            ("dinggezuo", "订个座"),
        ];
        for (inp, want) in valid_vo {
            let p1 = query(eng, inp, 6);
            assert!(
                p1.iter().any(|c| c == want),
                "{label} expected valid VO ge-split {want} for {inp}, got {p1:?}"
            );
        }
    }
}

#[test]
fn h1_clean_unaligned_single_char_prefixes_and_unsplit_deep_first_syl() {
    let (mut touch, _t1) = make_engine("h1_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("h1_pc", false, false, 0);

    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let zenme = query(eng, "zenmehuishi", 12);
        assert_eq!(zenme[0], "怎么回事", "{label}: {zenme:?}");
        for bad in ["则", "责", "泽", "择"] {
            assert!(
                !zenme.iter().take(6).any(|c| c == bad),
                "{label} H1 ze-char {bad} on Page 1 of zenmehuishi: {zenme:?}"
            );
        }

        let jiang = query(eng, "jiangdaoli", 64);
        assert_eq!(jiang[0], "讲道理", "{label}: {jiang:?}");
        for bad in ["间", "见", "家", "加", "及", "即", "机", "给"] {
            assert!(
                !jiang.iter().any(|c| c == bad),
                "{label} H1 unaligned {bad} inside jiangdaoli: {jiang:?}"
            );
        }

        let shui = query(eng, "shui", 48);
        for bad in ["属", "书", "数", "术", "树"] {
            assert!(
                !shui.iter().any(|c| c == bad),
                "{label} H1 unaligned shu-char {bad} inside shui: {shui:?}"
            );
        }

        // Vowel-boundary surnames (`许`/`徐` on `xuanlan`/`xuanran`, `李` on `lianjie`) must
        // remain available after `deep_first_syl` so names can be typed char-by-char.
        for inp in ["xuanlan", "xuanran"] {
            let list = query(eng, inp, 80);
            for surname in ["许", "徐"] {
                assert!(
                    list.iter().any(|c| c == surname),
                    "{label} H1 missing vowel-boundary surname {surname} on {inp}: {list:?}"
                );
            }
        }
        let lianjie = query(eng, "lianjie", 80);
        assert!(
            lianjie.iter().any(|c| c == "李"),
            "{label} H1 missing vowel-boundary surname 李 on lianjie: {lianjie:?}"
        );
    }

    // PC `jiaoan`: common `jiao` chars (`校`, `嚼`) must NOT be split behind `jia`/`ji` chars.
    let jiaoan = query(&mut *pc, "jiaoan", 80);
    let xiao_pos = jiaoan.iter().position(|c| c == "校").expect("校 in jiaoan");
    let jiao_pos = jiaoan.iter().position(|c| c == "嚼").expect("嚼 in jiaoan");
    for fallback in ["家", "及"] {
        if let Some(fb_pos) = jiaoan.iter().position(|c| c == fallback) {
            assert!(
                xiao_pos < fb_pos && jiao_pos < fb_pos,
                "PC H1 {fallback} ({fb_pos}) split 校 ({xiao_pos}) / 嚼 ({jiao_pos}): {jiaoan:?}"
            );
        }
    }
}

#[test]
fn h2_emoji_placement_single_syl_and_multichar() {
    let (mut touch, _t) = make_engine("h2_emoji", true, true, 0);

    // Single-syllable inputs: at most 1 emoji on Page 1, placed at slot #6 (index 5), never
    // evicting common homophones in slots #1..#5.
    let single_cases: &[(&str, &[&str])] = &[
        ("xia", &["下", "夏"]),
        ("jia", &["家", "加", "甲", "架", "假"]),
        ("si", &["四", "死", "斯", "司", "思"]),
        ("xi", &["西", "系", "习", "希", "喜"]),
        ("shi", &["是", "时", "使", "十", "事"]),
    ];
    for &(inp, must_on_p1) in single_cases {
        let p1 = query(&mut *touch, inp, 6);
        let emo_indices: Vec<usize> = p1
            .iter()
            .enumerate()
            .filter(|(_, c)| is_emoji_text(c))
            .map(|(i, _)| i)
            .collect();
        assert!(
            emo_indices.len() <= 1,
            "H2 >1 emoji on Page 1 of {inp}: {p1:?}"
        );
        if let Some(&idx) = emo_indices.first() {
            assert_eq!(
                idx, 5,
                "H2 single-syl emoji should be at slot #6 for {inp}: {p1:?}"
            );
        }
        for &ch in must_on_p1 {
            assert!(
                p1.iter().any(|c| c == ch),
                "H2 common char {ch} evicted from Page 1 of {inp}: {p1:?}"
            );
        }
    }

    // Multi-char words: at most 1 primary emoji, never splitting 1-char prefixes or emitting
    // redundant ZWJ gender variants.
    for inp in ["xihuan", "haode", "lianai", "buhaoyisi", "keyi"] {
        let list = query(&mut *touch, inp, 12);
        let emo_positions: Vec<(usize, &String)> = list
            .iter()
            .enumerate()
            .filter(|(_, c)| is_emoji_text(c))
            .collect();
        assert!(
            emo_positions.len() <= 1,
            "H2 >1 emoji on multi-char {inp}: {list:?}"
        );
        for &zwj in &["🙇‍♂️", "🙇‍♀️", "👩‍❤️‍👨", "👨‍❤️‍👨", "🙆‍♂️", "🙆‍♀️"]
        {
            assert!(
                !list.iter().any(|c| c == zwj),
                "H2 redundant ZWJ variant {zwj} on {inp}: {list:?}"
            );
        }
        if let Some(&(emo_idx, _)) = emo_positions.first() {
            let had_single_han_before = list[..emo_idx]
                .iter()
                .any(|c| c.chars().count() == 1 && !is_emoji_text(c));
            assert!(
                !had_single_han_before,
                "H2 emoji split 1-char prefix group on {inp}: {list:?}"
            );
        }
    }
}

#[test]
fn h3_polyphone_reading_penalties_and_shui_fix_guard() {
    let (mut touch, _t1) = make_engine("h3_poly_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("h3_poly_pc", false, false, 0);

    // `shui`: archaic `说` (`shuì`) must rank behind `谁`, `睡`, `税` on BOTH Touch and PC,
    // while real multi-char compounds (`弄堂`, `游说`) and legitimate 0-edit fixes (`zher` ->
    // `这儿`, `senme` fuzzy OFF -> `什么`) stay intact.
    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let shui = query(eng, "shui", 10);
        assert_eq!(shui[0], "水", "{label}: {shui:?}");
        let shuo_pos = shui.iter().position(|c| c == "说");
        for common in ["谁", "睡", "税"] {
            let pos = shui.iter().position(|c| c == common).expect(common);
            assert!(
                shuo_pos.is_none_or(|sp| pos < sp),
                "{label} H3 说 ranked ahead of {common} on shui: {shui:?}"
            );
        }

        let longtang = query(eng, "longtang", 6);
        assert_eq!(longtang[0], "弄堂", "{label}: {longtang:?}");
        let youshui = query(eng, "youshui", 6);
        assert_eq!(youshui[0], "游说", "{label}: {youshui:?}");

        let zher = query(eng, "zher", 6);
        assert_eq!(zher[0], "这儿", "{label} zher: {zher:?}");

        let senme = query(eng, "senme", 6);
        let shenme_pos = senme.iter().position(|c| c == "什么");
        let zenme_pos = senme.iter().position(|c| c == "怎么");
        assert!(
            shenme_pos.is_some_and(|sp| zenme_pos.is_none_or(|zp| sp < zp)),
            "{label} senme (fuzzy OFF) should prefer 什么 over 怎么: {senme:?}"
        );
    }

    // `woxianzaimeilong` with border tap on the `k`-side edge of `l` must rank `我现在没空` #1
    // instead of letting rare dialect `弄=lòng` (`我现在没弄`) crush it.
    let layout = make_qwerty_layout();
    touch.clear();
    touch.set_context("", "", false);
    let inp = "woxianzaimeilong";
    let (lx, ly) = key_center(&layout, b'l');
    let (kx, _) = key_center(&layout, b'k');
    let border_x = lx - (lx - kx) * 42 / 100;
    for (idx, b) in inp.bytes().enumerate() {
        if idx == 12 && b == b'l' {
            press_at(&mut *touch, b, border_x, ly);
        } else {
            let (cx, cy) = key_center(&layout, b);
            press_at(&mut *touch, b, cx, cy);
        }
    }
    let meilong: Vec<String> = touch.candidates(12).into_iter().map(|c| c.text).collect();
    assert_eq!(
        meilong[0], "我现在没空",
        "H3 border tap woxianzaimeilong should rank 我现在没空 #1, got {meilong:?}"
    );
}

#[test]
fn h4_single_syllable_browsing_clean_no_cut_short_or_gei_abbrs() {
    let (mut touch, _t) = make_engine("h4_single", true, false, 0);

    let gei = query(&mut *touch, "gei", 12);
    assert_eq!(gei[0], "给", "{gei:?}");
    for bad in ["孤儿", "高额", "高二", "感恩", "嘿", "黑"] {
        assert!(
            !gei.iter().any(|c| c == bad),
            "H4 leak {bad} on gei: {gei:?}"
        );
    }

    // Single syllables must not inject `cut_short` wrong-syllable LM guesses.
    let cut_short_cases: &[(&str, &[&str])] = &[
        ("ni", &["年"]),
        ("ji", &["就"]),
        ("yu", &["月", "元"]),
        ("de", &["等"]),
        ("zhe", &["真"]),
        ("le", &["类"]),
    ];
    for &(syl, banned) in cut_short_cases {
        let list = query(&mut *touch, syl, 20);
        for &bad in banned {
            assert!(
                !list.iter().any(|c| c == bad),
                "H4 cut_short leak {bad} on {syl}: {list:?}"
            );
        }
    }

    // `jiang`: common exact 1-char homophones (`将..蒋 疆 酱`) grouped before 2-char `监管`/`建国`.
    let jiang = query(&mut *touch, "jiang", 24);
    let jiang_2char = jiang
        .iter()
        .position(|c| c == "监管" || c == "建国")
        .unwrap_or(usize::MAX);
    for ch in ["将", "奖", "讲", "江", "姜", "降", "蒋", "疆", "酱"] {
        let pos = jiang.iter().position(|c| c == ch).expect(ch);
        assert!(
            pos < jiang_2char,
            "H4 1-char {ch} (pos {pos}) behind PartialLast ({jiang_2char}) on jiang: {jiang:?}"
        );
    }

    // `xian`: keeps genuine exact 2-syl `西安`, while common 1-char homophones precede `侠女`/`夏娜`.
    let xian = query(&mut *touch, "xian", 32);
    assert!(xian.iter().take(12).any(|c| c == "西安"), "{xian:?}");
    let xian_partial = xian
        .iter()
        .position(|c| c == "侠女" || c == "夏娜")
        .unwrap_or(usize::MAX);
    for ch in ["先", "现", "线", "县", "显", "限", "鲜", "仙", "贤", "陷"] {
        let pos = xian.iter().position(|c| c == ch).expect(ch);
        assert!(
            pos < xian_partial,
            "H4 1-char {ch} (pos {pos}) behind PartialLast ({xian_partial}) on xian: {xian:?}"
        );
    }
}

#[test]
fn h5_candidates_max_strictly_honored() {
    let (mut touch, _t) = make_engine("h5_max", true, true, 0);
    for inp in ["jiangdaoli", "nihao", "ceshiwozaidazine", "yidianr"] {
        touch.clear();
        for b in inp.bytes() {
            let _ = touch.key(&Key::press(b as u32, 0));
        }
        assert!(
            touch.candidates(0).is_empty(),
            "H5 candidates(0) should be empty on {inp}"
        );
        assert!(
            touch.candidates(-1).is_empty(),
            "H5 candidates(-1) should be empty on {inp}"
        );
        let p1 = touch.candidates(6);
        assert!(p1.len() <= 6, "H5 candidates(6) exceeded 6 on {inp}");
        assert!(
            touch.candidates(128).len() <= 128,
            "H5 candidates(128) exceeded 128 on {inp}"
        );
        let expected = p1[0].text.clone();
        touch.select_at(0);
        let committed = touch.take_commit();
        assert_eq!(committed, expected, "H5 pick(0) on {inp}");
    }
}

#[test]
fn m1_m2_m3_m4_clause_blowout_prefixes_typo_mashups_and_next_words() {
    let (mut touch, _t1) = make_engine("m1_m4_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("m1_m4_pc", false, false, 0);

    // M1: Blowout clauses (`womengyiqiquba`, `shengme`, `shengmeshihou`) recover cleanly even
    // with Fuzzy OFF on BOTH Touch and PC, while short fuzzy-off words remain protected.
    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let womeng = query(eng, "womengyiqiquba", 6);
        assert_eq!(womeng[0], "我们一起去吧", "{label} M1: {womeng:?}");
        let shengme = query(eng, "shengme", 6);
        assert_eq!(shengme[0], "什么", "{label} shengme: {shengme:?}");
        let shengmeshihou = query(eng, "shengmeshihou", 6);
        assert_eq!(
            shengmeshihou[0], "什么时候",
            "{label} shengmeshihou: {shengmeshihou:?}"
        );
        for &(inp, banned) in &[("zidao", "知道"), ("cifan", "吃饭"), ("mintian", "明天")] {
            let p1 = query(eng, inp, 6);
            assert_ne!(
                p1[0], banned,
                "{label} M1 short fuzzy-off word {inp} must stay protected: {p1:?}"
            );
        }
    }

    // M2: Obscure 2-char prefixes cutting `out[0]`'s second word in half stay off Page 1, while
    // high-frequency common 2-char prefixes (`tiantianqihenhao` -> `天天`) stay available.
    let meikong = query(&mut *touch, "woxianzaimeikong", 6);
    assert_eq!(meikong[0], "我现在没空", "{meikong:?}");
    assert!(
        !meikong.iter().any(|c| c == "涡线"),
        "M2 涡线 on woxianzaimeikong: {meikong:?}"
    );
    let fule = query(&mut *touch, "wozhendefule", 6);
    assert_eq!(fule[0], "我真的服了", "{fule:?}");
    assert!(
        !fule.iter().any(|c| c == "窝镇" || c == "沃镇"),
        "M2 窝镇/沃镇 on wozhendefule: {fule:?}"
    );
    let nidao = query(&mut *touch, "nidaojialema", 6);
    assert_eq!(nidao[0], "你到家了吗", "{nidao:?}");
    for bad in ["尼岛", "逆道", "泥刀"] {
        assert!(
            !nidao.iter().any(|c| c == bad),
            "M2 {bad} on nidaojialema: {nidao:?}"
        );
    }
    let tiantian = query(&mut *touch, "tiantianqihenhao", 12);
    assert!(
        tiantian.iter().any(|c| c == "天天"),
        "M2 high-freq prefix 天天 missing on tiantianqihenhao: {tiantian:?}"
    );

    // M3: High-confidence typo corrections suppress Pass-1 abbr Frankenstein mashups off Page 1.
    let meikomg = query(&mut *touch, "woxianzaimeikomg", 6);
    assert_eq!(meikomg[0], "我现在没空", "{meikomg:?}");
    for bad in ["我现在没可欧米伽", "我现在没可欧买尬"] {
        assert!(
            !meikomg.iter().any(|c| c == bad),
            "M3 Frankenstein {bad} on woxianzaimeikomg: {meikomg:?}"
        );
    }
    let yijimg = query(&mut *touch, "woyijimgchufale", 6);
    for bad in ["我以及曼谷出发了", "我以及美国出发了"] {
        assert!(
            !yijimg.iter().any(|c| c == bad),
            "M3 Frankenstein {bad} on woyijimgchufale: {yijimg:?}"
        );
    }
    let ksn = query(&mut *touch, "bangwoksnyixia", 6);
    assert!(
        !ksn.iter().any(|c| c == "帮我库什纳一下"),
        "M3 Frankenstein 帮我库什纳一下 on bangwoksnyixia: {ksn:?}"
    );
    let slr = query(&mut *touch, "zhenshitaigangslr", 6);
    for bad in ["真是太刚孙立人", "真是太刚十六日", "真是太刚胜利日"] {
        assert!(
            !slr.iter().any(|c| c == bad),
            "M3 Frankenstein {bad} on zhenshitaigangslr: {slr:?}"
        );
    }

    // M4: Next-word prediction returns 6 items and deduplicates sub-suffix overlaps (`一把汗`/`把汗`).
    touch.clear();
    touch.set_context("测试我在打字捏", "", false);
    let next_nie: Vec<String> = touch.candidates(6).into_iter().map(|c| c.text).collect();
    assert_eq!(next_nie.len(), 6, "M4 expected 6 next words: {next_nie:?}");
    assert!(
        !(next_nie.iter().any(|c| c == "一把汗") && next_nie.iter().any(|c| c == "把汗")),
        "M4 duplicate sub-suffix 一把汗/把汗: {next_nie:?}"
    );
}

fn query_with_ctx(eng: &mut dyn Engine, ctx: &str, input: &str, max: i32) -> Vec<String> {
    eng.clear();
    eng.set_context(ctx, "", false);
    for b in input.bytes() {
        let _ = eng.key(&Key::press(b as u32, 0));
    }
    eng.candidates(max).into_iter().map(|c| c.text).collect()
}

fn query_with_ctx_center_taps(
    eng: &mut dyn Engine,
    layout: &Layout,
    ctx: &str,
    input: &str,
    max: i32,
) -> Vec<String> {
    eng.clear();
    eng.set_context(ctx, "", false);
    for b in input.bytes() {
        let (cx, cy) = key_center(layout, b);
        press_at(eng, b, cx, cy);
    }
    eng.candidates(max).into_iter().map(|c| c.text).collect()
}

#[test]
fn live_trial_1_context_preserves_blowout_typo_recovery() {
    let (mut touch, _t1) = make_engine("lt1_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("lt1_pc", false, false, 0);
    let layout = make_qwerty_layout();

    for ctx in [
        "",
        "测试我在打字呢",
        "测试我在打字呢。",
        "你好啊",
        "今天天气很好",
        "我觉得不错",
    ] {
        let t_plain = query_with_ctx(&mut *touch, ctx, "jinyian", 6);
        assert_eq!(
            t_plain[0], "今天",
            "Touch jinyian (no taps) ctx={ctx:?}: {t_plain:?}"
        );
        let t_taps = query_with_ctx_center_taps(&mut *touch, &layout, ctx, "jinyian", 6);
        assert_eq!(
            t_taps[0], "今天",
            "Touch jinyian (center taps) ctx={ctx:?}: {t_taps:?}"
        );
        let p_plain = query_with_ctx(&mut *pc, ctx, "jinyian", 6);
        assert_eq!(p_plain[0], "今天", "PC jinyian ctx={ctx:?}: {p_plain:?}");
    }
}

#[test]
fn live_trial_2_archaic_single_char_polyphones_suppressed_with_context() {
    let (mut touch, _t1) = make_engine("lt2_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("lt2_pc", false, false, 0);

    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let shui_ctx = query_with_ctx(eng, "测试我在打字呢", "shui", 10);
        let shuo_pos = shui_ctx.iter().position(|c| c == "说");
        assert!(
            shuo_pos.is_none_or(|p| p >= 6),
            "{label} archaic 说 jumped onto Page 1 under context: {shui_ctx:?}"
        );
        for common in ["谁", "水", "睡", "税"] {
            let pos = shui_ctx.iter().position(|c| c == common).expect(common);
            assert!(
                shuo_pos.is_none_or(|sp| pos < sp),
                "{label} 说 ({shuo_pos:?}) ahead of {common} ({pos}) on ctx shui: {shui_ctx:?}"
            );
        }

        let cuo = query(eng, "cuo", 16);
        let zui_pos = cuo.iter().position(|c| c == "最");
        for common in ["错", "措", "搓", "磋", "撮"] {
            let pos = cuo.iter().position(|c| c == common).expect(common);
            assert!(
                zui_pos.is_none_or(|zp| pos < zp),
                "{label} 最 ({zui_pos:?}) ahead of {common} ({pos}) on cuo: {cuo:?}"
            );
        }

        let ta = query(eng, "ta", 16);
        let tai_pos = ta.iter().position(|c| c == "太");
        for common in ["他", "她", "它", "塔", "踏", "塌", "榻"] {
            let pos = ta.iter().position(|c| c == common).expect(common);
            assert!(
                tai_pos.is_none_or(|tp| pos < tp),
                "{label} 太 ({tai_pos:?}) ahead of {common} ({pos}) on ta: {ta:?}"
            );
        }

        // Real multi-char compounds keep their readings intact.
        assert_eq!(query(eng, "longtang", 6)[0], "弄堂");
        assert_eq!(query(eng, "youshui", 6)[0], "游说");

        // Colloquial everyday readings remain first-class (exempt from archaic penalty).
        let ng = query(eng, "ng", 10);
        assert!(
            ng.iter().any(|c| c == "嗯"),
            "{label} ng missing 嗯 in top 10: {ng:?}"
        );
        let ng_sent = query(eng, "ngwozhidaole", 6);
        assert!(
            ng_sent.iter().take(3).any(|c| c == "嗯我知道了"),
            "{label} ngwozhidaole missing 嗯我知道了 in top 3: {ng_sent:?}"
        );
        let nei = query(eng, "nei", 6);
        assert!(
            nei.iter().any(|c| c == "那") && nei.iter().any(|c| c == "哪"),
            "{label} nei missing 那/哪 on Page 1: {nei:?}"
        );
        let hei = query(eng, "hei", 6);
        assert!(
            hei.iter().any(|c| c == "嗨"),
            "{label} hei missing 嗨 on Page 1: {hei:?}"
        );
        let za = query(eng, "za", 6);
        assert!(
            za.iter().any(|c| c == "咱"),
            "{label} za missing 咱 on Page 1: {za:?}"
        );
    }

    // `zhuai` keeps `转` reachable on PC around #3.
    let zhuai_pc = query(&mut *pc, "zhuai", 6);
    assert!(
        zhuai_pc.iter().any(|c| c == "转"),
        "PC zhuai missing 转 on Page 1: {zhuai_pc:?}"
    );
}

#[test]
fn live_trial_3_traditional_mode_zero_duplicates() {
    let tmp = TempDir::new("lt3_trad");
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: true,
    });
    assert!(base.available());
    let s = Settings {
        page_size: 6,
        emoji: Some(false),
        traditional: Some(true),
        ..Settings::default()
    };
    base.apply_settings(&s, false);

    let zh_paths = ChineseModelPaths {
        model: zh_model(),
        threads: 1,
        synchronous: true,
        next_words: true,
        ..Default::default()
    };
    let mut eng = with_chinese_model(base, zh_paths, None);

    let trad_inputs = [
        "gei", "yun", "zhong", "shui", "jiang", "lv", "guo", "guan", "ni", "nihao",
    ];
    for inp in trad_inputs {
        let list = query(&mut *eng, inp, 128);
        assert!(!list.is_empty(), "empty Traditional list for {inp}");
        let mut seen = std::collections::HashSet::new();
        for (idx, text) in list.iter().enumerate() {
            assert!(
                seen.insert(text.clone()),
                "Traditional mode emitted duplicate `{text}` at #{idx} for `{inp}`: {:?}",
                &list[..list.len().min(30)]
            );
        }
    }

    // Highlight index 1 on simplified `gei`, toggle Traditional (collapses to 1 candidate `給`),
    // and press Space -> resets highlight cleanly and commits `給`.
    let mut py = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: tmp.str(),
        touch: false,
    });
    for b in b"gei" {
        let _ = py.key(&Key::press(*b as u32, 0));
    }
    py.highlight_at(1);
    assert_eq!(py.highlighted(), 1);
    py.set_alternate(true);
    assert_eq!(py.highlighted(), 0);
    let _ = py.key(&Key::press(sebtype_core::keysym::SPACE, 0));
    assert_eq!(py.take_commit(), "給");
}

#[test]
fn live_trial_4_preserves_exact_full_span_sentences_and_monotonic_order() {
    let (mut touch, _t1) = make_engine("lt4_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("lt4_pc", false, false, 0);

    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let by = query(eng, "buyaofangxiangcaixiexie", 12);
        let xc_pos = by
            .iter()
            .position(|c| c == "不要放香菜谢谢")
            .unwrap_or_else(|| panic!("{label} missing 不要放香菜谢谢: {by:?}"));
        let pfx_pos = by.iter().position(|c| c == "不要").unwrap_or(by.len());
        assert!(
            xc_pos < pfx_pos,
            "{label} 不要放香菜谢谢 ({xc_pos}) must precede prefix 不要 ({pfx_pos}): {by:?}"
        );

        let jw = query(eng, "jiwuchuzhu", 12);
        let jw_pos = jw
            .iter()
            .position(|c| c == "即无处住")
            .unwrap_or_else(|| panic!("{label} missing 即无处住: {jw:?}"));
        let jw_pfx = jw.iter().position(|c| c == "机务处").unwrap_or(jw.len());
        assert!(
            jw_pos < jw_pfx,
            "{label} 即无处住 ({jw_pos}) must precede prefix 机务处 ({jw_pfx}): {jw:?}"
        );

        let jd = query(eng, "jiangdaoli", 128);
        let mut saw_single = false;
        for (i, c) in jd.iter().enumerate() {
            let len = c.chars().count();
            if len == 1 {
                saw_single = true;
            } else if saw_single && len > 1 {
                panic!("{label} jiangdaoli emitted multi-char `{c}` at #{i} after 1-char");
            }
        }
    }
}

#[test]
fn live_trial_5_protects_clean_exact_inputs_and_ranks_disabled_fuzzy_blowout() {
    let (mut touch, _t1) = make_engine("lt5_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("lt5_pc", false, false, 0);

    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let rui = query(eng, "rui", 10);
        assert_eq!(rui[0], "瑞", "{label} rui: {rui:?}");
        assert!(
            !rui.iter().take(6).any(|c| c == "对"),
            "{label} 1-edit 对 hijacked rui Page 1: {rui:?}"
        );

        let zhua = query(eng, "kuaidianlaibangwozhua", 8);
        assert_eq!(
            zhua[0], "快点来帮我抓",
            "{label} kuaidianlaibangwozhua: {zhua:?}"
        );

        let mudi = query(eng, "mudiyouyang", 10);
        assert!(
            !mudi.iter().any(|c| c == "目的有严格"),
            "{label} extra-char 目的有严格 leaked on mudiyouyang: {mudi:?}"
        );

        let tj = query(eng, "taijuanglewozhendefule", 8);
        assert_eq!(
            tj[0], "太卷了我真的服了",
            "{label} taijuanglewozhendefule (fuzzy OFF): {tj:?}"
        );
    }

    let zw_pc = query(&mut *pc, "zouweihenhao", 6);
    assert_eq!(zw_pc[0], "走位很好", "PC zouweihenhao: {zw_pc:?}");
    assert!(
        !zw_pc.iter().any(|c| c == "作为很好"),
        "PC zouweihenhao leaked 1-edit 作为很好 on Page 1: {zw_pc:?}"
    );

    // Non-top/page_end candidate preservation checks from PR #916 review.
    let ymy = query(&mut *touch, "yimyiyang", 6);
    assert!(
        ymy.iter().any(|c| c == "一模一样"),
        "Touch yimyiyang missing 一模一样: {ymy:?}"
    );
    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let yajd = query(eng, "yianjiudong", 8);
        assert!(
            yajd.iter().any(|c| c == "一看就懂"),
            "{label} yianjiudong missing 一看就懂: {yajd:?}"
        );
    }
    let yw = query_with_ctx(&mut *touch, "目前美军", "yeweijinruilang", 6);
    assert_eq!(yw[0], "也未进入伊朗", "Touch ctx yeweijinruilang: {yw:?}");
}

#[test]
fn live_trial_7_erhua_everyday_words_and_zher_monotonic() {
    let (mut touch, _t1) = make_engine("lt7_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("lt7_pc", false, false, 0);

    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let nar = query(eng, "nar", 6);
        assert!(
            nar.iter().any(|c| c == "哪儿") && nar.iter().any(|c| c == "那儿"),
            "{label} nar missing 哪儿/那儿 on Page 1: {nar:?}"
        );
        let zainar = query(eng, "zainar", 6);
        assert!(
            zainar.iter().any(|c| c == "在哪儿") && zainar.iter().any(|c| c == "在那儿"),
            "{label} zainar missing 在哪儿/在那儿 on Page 1: {zainar:?}"
        );
        for &(inp, want) in &[
            ("wanr", "玩儿"),
            ("huir", "会儿"),
            ("shir", "事儿"),
            ("bianr", "边儿"),
            ("wanshangqunarwanr", "晚上去哪儿玩儿"),
            ("yidianr", "一点儿"),
        ] {
            let p1 = query(eng, inp, 6);
            assert!(
                p1.iter().any(|c| c == want),
                "{label} erhua `{inp}` missing `{want}` on Page 1: {p1:?}"
            );
        }

        let zher = query(eng, "zher", 16);
        assert_eq!(zher[0], "这儿", "{label} zher: {zher:?}");
        for bad in ["朱二人", "赵二人"] {
            assert!(
                !zher.iter().any(|c| c == bad),
                "{label} zher emitted 3-char `{bad}` after 2-char words: {zher:?}"
            );
        }
    }

    // `erhua_mask` must also filter `PartialLast` hits in the lattice (`dirc` != `第二次`,
    // `huarj` != `华尔街`).
    let mut dict = sebtype_pinyin::PinyinDict::new();
    assert!(dict.open_file(zh_dict(), 0, 0));
    let mut lat = sebtype_pinyin::PinyinLattice::new();
    lat.init(std::sync::Arc::new(dict), true);
    let dirc: Vec<String> = lat
        .decode("dirc", None, 12, false, u32::MAX)
        .into_iter()
        .map(|c| c.text)
        .collect();
    assert!(
        !dirc.iter().any(|c| c == "第二次"),
        "lattice dirc leaked non-儿 PartialLast 第二次: {dirc:?}"
    );
    let huarj: Vec<String> = lat
        .decode("huarj", None, 12, false, u32::MAX)
        .into_iter()
        .map(|c| c.text)
        .collect();
    assert!(
        !huarj.iter().any(|c| c == "华尔街"),
        "lattice huarj leaked non-儿 PartialLast 华尔街: {huarj:?}"
    );

    // Erhua learning: picking `玩儿` on `wanr` and `哪儿` on `nar` pins each to #1 on next type.
    for (inp, want) in [("wanr", "玩儿"), ("nar", "哪儿")] {
        let p1 = query(&mut *touch, inp, 6);
        let idx = p1
            .iter()
            .position(|c| c == want)
            .unwrap_or_else(|| panic!("missing {want} on {inp}: {p1:?}")) as i32;
        touch.select_at(idx);
        assert_eq!(touch.take_commit(), want);
        let after = query(&mut *touch, inp, 6);
        assert_eq!(
            after[0], want,
            "learned erhua {want} did not reach #1 on {inp}: {after:?}"
        );
    }
}

#[test]
fn live_trial_8_single_syl_hygiene_ng_monotonic_and_typo_mashups() {
    let (mut touch, _t1) = make_engine("lt8_touch", true, false, 0);

    // `hen`: no `he+n` partial leak (`和`/`合`/`河`) and no 2-char `河南` splitting 1-char list.
    let hen = query(&mut *touch, "hen", 48);
    for bad in ["和", "合", "河", "河南", "河内", "核能"] {
        assert!(!hen.iter().any(|c| c == bad), "hen leaked `{bad}`: {hen:?}");
    }

    // Common single syllables: no 2-char abbrs/PartialLasts splitting 1-char homophone lists.
    for &(syl, banned) in &[
        ("wo", &["玩偶", "围殴", "王鸥"][..]),
        ("jiang", &["监管", "建国", "间隔"][..]),
        ("de", &["第二", "点儿", "地儿"][..]),
        ("le", &["零二", "绿萼", "莱恩"][..]),
        ("ta", &["图案", "提案", "天安"][..]),
    ] {
        let list = query(&mut *touch, syl, 48);
        for &bad in banned {
            assert!(
                !list.iter().any(|c| c == bad),
                "{syl} leaked 2-char `{bad}` into 1-char list: {list:?}"
            );
        }
    }

    // `ng`: monotonic character lengths (all 2-char before 1-char `嗯`, no 2->1->2 split).
    let ng = query(&mut *touch, "ng", 48);
    let mut saw_one = false;
    for (i, c) in ng.iter().enumerate() {
        if !c.chars().all(sebtype_pinyin::is_han) {
            continue;
        }
        let len = c.chars().count();
        if len == 1 {
            saw_one = true;
        } else if saw_one && len > 1 {
            panic!("ng emitted 2-char `{c}` at #{i} after 1-char: {ng:?}");
        }
    }

    // Residual M2/M3 typo-sentence mashups & obscure 2-char cutters.
    let jyw = query(&mut *touch, "jinyianwsnshang", 6);
    assert_eq!(jyw[0], "今天晚上", "jinyianwsnshang: {jyw:?}");
    assert!(
        !jyw.iter().any(|c| c == "近一万万上"),
        "jinyianwsnshang leaked extra-char 近一万万上: {jyw:?}"
    );

    let wbzd = query(&mut *touch, "wobuzhidaozrmmeshuo", 6);
    assert_eq!(wbzd[0], "我不知道怎么说", "wobuzhidaozrmmeshuo: {wbzd:?}");
    for bad in ["我不知道则慢慢儿说", "我不知道灼人秘密说"] {
        assert!(
            !wbzd.iter().any(|c| c == bad),
            "wobuzhidaozrmmeshuo leaked `{bad}`: {wbzd:?}"
        );
    }

    let myz = query(&mut *touch, "mingyianzasohangjian", 6);
    assert_eq!(myz[0], "明天早上见", "mingyianzasohangjian: {myz:?}");
    assert!(
        !myz.iter().any(|c| c == "名义按照房间"),
        "mingyianzasohangjian leaked extra-char 名义按照房间: {myz:?}"
    );

    let mk = query(&mut *touch, "woxianzaimeikomg", 6);
    assert_eq!(mk[0], "我现在没空", "woxianzaimeikomg: {mk:?}");
    assert!(!mk.iter().any(|c| c == "涡线"), "woxianzaimeikomg: {mk:?}");

    let xh = query(&mut *touch, "woxihuanzhrge", 6);
    assert_eq!(xh[0], "我喜欢这个", "woxihuanzhrge: {xh:?}");
    assert!(!xh.iter().any(|c| c == "沃西"), "woxihuanzhrge: {xh:?}");

    let cf = query(&mut *touch, "woyijimgchufale", 6);
    assert_eq!(cf[0], "我已经出发了", "woyijimgchufale: {cf:?}");
    assert!(!cf.iter().any(|c| c == "沃伊"), "woyijimgchufale: {cf:?}");
}

#[test]
fn zh_dict_070_modern_traditional_no_jp_shinjitai_and_ji_polyphone_hygiene() {
    let (mut touch, _t1) = make_engine("zh070_simp_touch", true, false, 0);
    let (mut pc, _t2) = make_engine("zh070_simp_pc", false, false, 0);

    // 1. Modern Traditional Chinese via TWVariants (no Kangxi 喫/爲/麪/裏) + round-trip safety
    // (`着` stays `着`, `公里` stays `公里`).
    let trad_tmp = TempDir::new("zh070_trad");
    let mut trad_base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: trad_tmp.str(),
        touch: true,
    });
    assert!(trad_base.available());
    trad_base.apply_settings(
        &Settings {
            page_size: 6,
            emoji: Some(false),
            traditional: Some(true),
            ..Settings::default()
        },
        false,
    );
    let mut trad = with_chinese_model(
        trad_base,
        ChineseModelPaths {
            model: zh_model(),
            threads: 1,
            synchronous: true,
            next_words: true,
            ..Default::default()
        },
        None,
    );
    trad.set_layout(&make_qwerty_layout());

    for &(inp, expect0) in &[
        ("woxiangchifan", "我想吃飯"),
        ("chifan", "吃飯"),
        ("chimian", "吃麵"),
        ("miantiao", "麵條"),
        ("weishenme", "為什麼"),
        ("chengwei", "成為"),
        ("limian", "裡面"),
        ("gongli", "公里"),
        ("mabi", "麻痺"),
        ("gei", "給"),
    ] {
        let cands = query(&mut *trad, inp, 6);
        assert_eq!(
            cands[0], expect0,
            "Traditional `{inp}` expected #1 `{expect0}`, got {cands:?}"
        );
    }

    // Round-trip safety on `zh.dict` CONV tables (`着` stays `着`, `公里` stays `公里`, `吃麵` -> `吃面`).
    let mut dict = sebtype_pinyin::PinyinDict::new();
    assert!(dict.open_file(zh_dict(), 0, 0));
    assert_eq!(dict.to_traditional("看着"), "看着");
    assert_eq!(dict.to_simplified("看着"), "看着");
    assert_eq!(dict.to_traditional("为着"), "為着");
    assert_eq!(dict.to_simplified("為着"), "为着");
    assert_eq!(dict.to_traditional("我想吃饭"), "我想吃飯");
    assert_eq!(dict.to_simplified("我想吃飯"), "我想吃饭");
    assert_eq!(dict.to_traditional("吃面条"), "吃麵條");
    assert_eq!(dict.to_simplified("吃麵條"), "吃面条");
    assert_eq!(dict.to_traditional("公里里程故里里面"), "公里里程故里裡面");
    assert_eq!(dict.to_simplified("公里里程故里裡面"), "公里里程故里里面");
    assert_eq!(dict.to_traditional("麻痹"), "麻痺");
    assert_eq!(dict.to_simplified("麻痺"), "麻痹");
    assert_eq!(dict.to_traditional("排泄系统"), "排泄系統");
    assert_eq!(dict.to_traditional("踊跃发言"), "踊躍發言");
    assert_eq!(dict.to_traditional("同流合污"), "同流合污");

    // 2. Zero Japanese Shinjitai compounds in both Simplified and Traditional modes.
    for (label, eng) in [
        ("simp_touch", touch.as_mut()),
        ("simp_pc", pc.as_mut()),
        ("trad_touch", trad.as_mut()),
    ] {
        for &(inp, banned) in &[
            ("zhidao", &["鉄道"][..]),
            ("tiedao", &["鉄道"][..]),
            ("guanxi", &["関系", "関西"][..]),
            ("toufa", &["头髪", "頭髪"][..]),
        ] {
            let list = query(eng, inp, 64);
            for &bad in banned {
                assert!(
                    !list.iter().any(|c| c == bad),
                    "{label} `{inp}` leaked JP Shinjitai `{bad}`: {list:?}"
                );
            }
        }
    }

    // 3. `ji` ranks everyday primary chars cleanly ahead of `给`, while `gei` keeps `给` #1,
    // and standalone secondary readings `还=huan` and `着=zhao` stay first-class.
    for (label, eng) in [("touch", touch.as_mut()), ("pc", pc.as_mut())] {
        let gei = query(eng, "gei", 6);
        assert_eq!(gei[0], "给", "{label} gei: {gei:?}");

        let ji = query(eng, "ji", 64);
        let gei_pos = ji.iter().position(|c| c == "给");
        for common in [
            "继", "技", "几", "己", "季", "极", "既", "际", "吉", "急", "纪",
        ] {
            let pos = ji
                .iter()
                .position(|c| c == common)
                .unwrap_or_else(|| panic!("{label} ji missing `{common}`: {ji:?}"));
            assert!(
                gei_pos.is_none_or(|gp| pos < gp),
                "{label} ji ranked 给 ({gei_pos:?}) ahead of `{common}` ({pos}): {ji:?}"
            );
        }

        let hbq = query(eng, "huanbuqing", 6);
        assert_eq!(hbq[0], "还不清", "{label} huanbuqing: {hbq:?}");
        let mthn = query(eng, "mingtianhuanni", 6);
        assert_eq!(mthn[0], "明天还你", "{label} mingtianhuanni: {mthn:?}");
        let khq = query(eng, "kuaihuanqian", 6);
        assert_eq!(khq[0], "快还钱", "{label} kuaihuanqian: {khq:?}");
        let huanni = query(eng, "huanni", 6);
        assert!(
            huanni.iter().any(|c| c == "还你"),
            "{label} huanni missing 还你 on Page 1: {huanni:?}"
        );
        let huan = query(eng, "huan", 6);
        assert!(
            huan.iter().any(|c| c == "还"),
            "{label} huan missing 还 on Page 1: {huan:?}"
        );
        let zhao = query(eng, "zhao", 6);
        assert!(
            zhao.iter().any(|c| c == "着"),
            "{label} zhao missing 着 on Page 1: {zhao:?}"
        );
    }
}
