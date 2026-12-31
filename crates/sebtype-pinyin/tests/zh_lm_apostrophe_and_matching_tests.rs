// Regression tests for Wave 1 Chinese LM apostrophe boundaries, j/q/x/y+v matching,
// nve lattice ranking, 1-edit exact-protect, and RecentContext Traditional->Simplified dedup.
// Apache-2.0, SebType.

use std::path::Path;
use std::sync::Arc;

use sebtype_core::{Engine, Field, Key, Lang, RecentContext, Settings};
use sebtype_pinyin::{
    make_pinyin, with_chinese_model, ChineseModelPaths, PinyinDict, PinyinLattice, PinyinPaths,
};

fn repo_file(rel: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
        .to_string_lossy()
        .into_owned()
}

fn type_str(eng: &mut dyn Engine, s: &str) {
    for b in s.bytes() {
        let _ = eng.key(&Key::press(b as u32, 0));
    }
}

fn make_lm_engine(touch: bool) -> Box<dyn Engine> {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: repo_file("data/chinese/zh.dict"),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch,
    });
    assert!(base.available());
    let zh_paths = ChineseModelPaths {
        model: repo_file("engines/sebtype-lm/chinese.sblm"),
        threads: 2,
        synchronous: true,
        next_words: touch,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_chinese_model(base, zh_paths, None);
    let s = Settings {
        fuzzy_pinyin: 0,
        emoji: Some(false),
        ..Settings::default()
    };
    eng.apply_settings(&s, true);
    eng.set_field(Field::Text);
    eng
}

fn query_with_preedit(eng: &mut dyn Engine, input: &str, max: i32) -> (String, Vec<String>) {
    eng.clear();
    type_str(eng, input);
    let pre = eng.preedit().text();
    let cands = eng.candidates(max).into_iter().map(|c| c.text).collect();
    (pre, cands)
}

#[test]
fn bug1_lm_respects_explicit_apostrophe_boundaries_and_preedit() {
    for touch in [false, true] {
        let mut eng = make_lm_engine(touch);

        // 1. tadefan'ganhenhao -> must keep fan'gan (反感), never merge into 方案.
        let (pre, cands) = query_with_preedit(&mut *eng, "tadefan'ganhenhao", 6);
        assert_eq!(
            pre, "ta de fan gan hen hao",
            "touch={touch} preedit crossed apostrophe: cands={cands:?}"
        );
        assert!(
            cands[0].contains("反感"),
            "touch={touch} tadefan'ganhenhao top-1 expected 反感: {cands:?}"
        );
        assert!(
            !cands.iter().any(|c| c.contains("方案")),
            "touch={touch} tadefan'ganhenhao leaked boundary-crossing 方案: {cands:?}"
        );

        // 2. zhegeyu'ehenduo -> must keep yu'e (余额), never merge into 月.
        let (pre, cands) = query_with_preedit(&mut *eng, "zhegeyu'ehenduo", 6);
        assert_eq!(
            pre, "zhe ge yu e hen duo",
            "touch={touch} preedit crossed apostrophe: cands={cands:?}"
        );
        assert_eq!(
            cands[0], "这个余额很多",
            "touch={touch} zhegeyu'ehenduo: {cands:?}"
        );
        assert!(
            !cands.iter().any(|c| c.contains('月')),
            "touch={touch} zhegeyu'ehenduo leaked boundary-crossing 月: {cands:?}"
        );

        // 3. wozuotianmailejianpi'ao -> must keep pi'ao (皮袄), never merge into 检票/票.
        let (pre, cands) = query_with_preedit(&mut *eng, "wozuotianmailejianpi'ao", 6);
        assert_eq!(
            pre, "wo zuo tian mai le jian pi ao",
            "touch={touch} preedit crossed apostrophe: cands={cands:?}"
        );
        assert_eq!(
            cands[0], "我昨天买了件皮袄",
            "touch={touch} wozuotianmailejianpi'ao: {cands:?}"
        );
        assert!(
            !cands.iter().any(|c| c.contains('票')),
            "touch={touch} wozuotianmailejianpi'ao leaked boundary-crossing 票: {cands:?}"
        );

        // 4. zhegeqi'ehenkeai -> must keep qi'e (企鹅), never merge into 切痕/切.
        let (pre, cands) = query_with_preedit(&mut *eng, "zhegeqi'ehenkeai", 6);
        assert_eq!(
            pre, "zhe ge qi e hen ke ai",
            "touch={touch} preedit crossed apostrophe: cands={cands:?}"
        );
        assert_eq!(
            cands[0], "这个企鹅很可爱",
            "touch={touch} zhegeqi'ehenkeai: {cands:?}"
        );
        assert!(
            !cands.iter().any(|c| c.contains('切')),
            "touch={touch} zhegeqi'ehenkeai leaked boundary-crossing 切: {cands:?}"
        );

        // 5. Trailing apostrophe `xi'an'` still enforces `xi'an` boundary (never merges to 先).
        let (pre, cands) = query_with_preedit(&mut *eng, "xi'an'", 6);
        assert!(
            pre == "xi an" || pre == "xi an'",
            "touch={touch} xi'an' unexpected preedit {pre:?}: cands={cands:?}"
        );
        assert_eq!(cands[0], "西安", "touch={touch} xi'an': {cands:?}");
        assert!(
            !cands.iter().any(|c| c == "先"),
            "touch={touch} xi'an' merged across apostrophe into 先: {cands:?}"
        );
    }
}

#[test]
fn bug2_lm_normalizes_jqxy_v_to_u_without_nv_lv_hijack() {
    for touch in [false, true] {
        let mut eng = make_lm_engine(touch);

        let (_, jv) = query_with_preedit(&mut *eng, "jv", 6);
        assert!(
            !jv.iter()
                .any(|c| matches!(c.as_str(), "女" | "虐" | "绿" | "律" | "吕")),
            "touch={touch} jv hijacked by nv/lv/nve: {jv:?}"
        );

        let (_, jve) = query_with_preedit(&mut *eng, "jve", 6);
        assert!(
            matches!(jve[0].as_str(), "觉" | "决" | "绝" | "角"),
            "touch={touch} jve top-1 expected jue homophone: {jve:?}"
        );
        assert!(
            !jve.iter()
                .any(|c| matches!(c.as_str(), "女儿" | "虐" | "女")),
            "touch={touch} jve hijacked by nv/nve: {jve:?}"
        );

        let (_, qv) = query_with_preedit(&mut *eng, "qv", 6);
        assert_eq!(qv[0], "去", "touch={touch} qv: {qv:?}");
        assert!(
            !qv.iter()
                .any(|c| matches!(c.as_str(), "女" | "吕" | "律" | "绿")),
            "touch={touch} qv leaked nv/lv: {qv:?}"
        );

        let (_, xv) = query_with_preedit(&mut *eng, "xv", 6);
        assert!(
            !xv.iter()
                .any(|c| matches!(c.as_str(), "女" | "律" | "绿" | "吕")),
            "touch={touch} xv leaked nv/lv: {xv:?}"
        );

        let (_, yv) = query_with_preedit(&mut *eng, "yv", 6);
        assert!(
            !yv.iter()
                .any(|c| matches!(c.as_str(), "女" | "律" | "绿" | "吕")),
            "touch={touch} yv leaked nv/lv: {yv:?}"
        );

        let (_, xvesheng) = query_with_preedit(&mut *eng, "xvesheng", 6);
        assert_eq!(xvesheng[0], "学生", "touch={touch} xvesheng: {xvesheng:?}");
        assert!(
            !xvesheng.iter().any(|c| c.contains('女')),
            "touch={touch} xvesheng leaked nv: {xvesheng:?}"
        );

        let (_, qveding) = query_with_preedit(&mut *eng, "qveding", 6);
        assert_eq!(qveding[0], "确定", "touch={touch} qveding: {qveding:?}");
        assert!(
            !qveding.iter().any(|c| c.contains('略')),
            "touch={touch} qveding leaked lve: {qveding:?}"
        );
    }
}

#[test]
fn bug3_nve_lattice_exact_single_syllable_beats_partial_nv_er() {
    let mut dict = PinyinDict::new();
    assert!(dict.open_file(repo_file("data/chinese/zh.dict"), 0, 0));
    let dict = Arc::new(dict);

    for touch in [false, true] {
        let mut lat = PinyinLattice::new();
        lat.init(Arc::clone(&dict), touch);

        let nve = lat.decode("nve", None, 8, false, u32::MAX);
        assert_eq!(
            nve[0].text, "虐",
            "touch={touch} nve top-1 should be exact 虐: {nve:?}"
        );
        assert_eq!(
            nve[1].text, "疟",
            "touch={touch} nve top-2 should be exact 疟: {nve:?}"
        );
        let nve_nv_er_pos = nve.iter().position(|c| c.text == "女儿");
        assert!(
            nve_nv_er_pos.is_none_or(|pos| pos >= 2),
            "touch={touch} partial 女儿 must rank behind exact 虐/疟 on nve: {nve:?}"
        );

        // Ensure full `nver` still returns `女儿` at #0 and `nue` still returns `虐` at #0.
        let nver = lat.decode("nver", None, 6, false, u32::MAX);
        assert_eq!(nver[0].text, "女儿", "touch={touch} nver: {nver:?}");
        let nue = lat.decode("nue", None, 6, false, u32::MAX);
        assert_eq!(nue[0].text, "虐", "touch={touch} nue: {nue:?}");
    }

    // Also verify end-to-end with the LM enabled.
    for touch in [false, true] {
        let mut eng = make_lm_engine(touch);
        let (_, nve) = query_with_preedit(&mut *eng, "nve", 6);
        assert_eq!(
            nve[0], "虐",
            "touch={touch} LM nve top-1 should be 虐: {nve:?}"
        );
        assert_ne!(
            nve[0], "女儿",
            "touch={touch} LM nve hijacked by 女儿: {nve:?}"
        );
    }
}

#[test]
fn bug4_exact_valid_two_syllable_inputs_protected_while_invalid_typos_recover() {
    let mut pc = make_lm_engine(false);

    // Exact valid 2-syllable inputs must NOT be hijacked at #0 by 1-edit typos.
    for (inp, forbidden_hijack) in [
        ("bihao", "你好"),
        ("zhonghuo", "中国"),
        ("neiyou", "没有"),
        ("tuoguo", "透过"),
    ] {
        let (_, cands) = query_with_preedit(&mut *pc, inp, 6);
        assert_ne!(
            cands[0], forbidden_hijack,
            "PC {inp} hijacked at #0 by {forbidden_hijack}: {cands:?}"
        );
    }

    // Touch mode also protects non-word 2-syllable inputs (`bihao`, `neiyou`, `tuoguo`).
    let mut touch = make_lm_engine(true);
    for (inp, forbidden_hijack) in [("bihao", "你好"), ("neiyou", "没有"), ("tuoguo", "透过")]
    {
        let (_, cands) = query_with_preedit(&mut *touch, inp, 6);
        assert_ne!(
            cands[0], forbidden_hijack,
            "Touch {inp} hijacked at #0 by {forbidden_hijack}: {cands:?}"
        );
    }

    // Genuine typo recovery on invalid/garbled Pinyin must keep working on both PC and Touch.
    for (label, eng) in [("PC", pc.as_mut()), ("Touch", touch.as_mut())] {
        for (inp, want) in [
            ("nhiao", "你好"),
            ("shjei", "世界"),
            ("woemn", "我们"),
            ("pengoyu", "朋友"),
            ("jinyian", "今天"),
            ("xianzia", "现在"),
        ] {
            let (_, cands) = query_with_preedit(eng, inp, 6);
            assert_eq!(
                cands[0], want,
                "{label} typo recovery regressed on {inp}: {cands:?}"
            );
        }
    }
}

#[test]
fn bug5_recent_context_traditional_entry_normalized_in_simplified_mode() {
    for touch in [false, true] {
        let mut eng = make_lm_engine(touch);
        let recent = Arc::new(RecentContext::default());
        recent.record_commit("scope1", "五臺", "wutai", Lang::Chinese);
        eng.set_recent_context(Some(recent), "scope1");

        let (_, cands) = query_with_preedit(&mut *eng, "wutai", 10);
        assert!(
            !cands.iter().any(|c| c == "五臺"),
            "touch={touch} Simplified mode leaked raw Traditional duplicate 五臺: {cands:?}"
        );
        assert!(
            cands.iter().any(|c| c == "五台"),
            "touch={touch} Simplified mode missing normalized 五台: {cands:?}"
        );
        // Ensure no duplicate "五台" entries either.
        let count_wutai = cands.iter().filter(|c| c.as_str() == "五台").count();
        assert_eq!(
            count_wutai, 1,
            "touch={touch} duplicate 五台 in Simplified mode: {cands:?}"
        );
    }
}
