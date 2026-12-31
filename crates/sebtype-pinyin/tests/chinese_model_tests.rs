// Chinese Pinyin LM integration tests running on real `data/chinese/zh.dict` + `engines/sebtype-lm/chinese.sblm`.
// Apache-2.0, SebType.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sebtype_core::{fuzzy, keysym, Engine, Field, Key, KeyRect, Keys, Layout, Settings};
use sebtype_pinyin::{
    make_pinyin, with_chinese_model, ChineseModelPaths, ChineseRankDump, PinyinPaths,
};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sebtype_zh_model_{}_{}_{}",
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

fn type_str(eng: &mut dyn Engine, s: &str) {
    for b in s.bytes() {
        let _ = eng.key(&Key::press(b as u32, 0));
    }
}

fn cp_count(s: &str) -> usize {
    s.chars().count()
}

fn rank_of(list: &[String], w: &str) -> Option<usize> {
    list.iter().position(|x| x == w)
}

fn not_in_top_3(list: &[String], w: &str) -> bool {
    rank_of(list, w).is_none_or(|r| r >= 3)
}

fn not_on_page_1(list: &[String], w: &str, page_size: usize) -> bool {
    rank_of(list, w).is_none_or(|r| r >= page_size)
}

fn query_eng(eng: &mut dyn Engine, ctx: &str, input: &str, max: i32) -> Vec<String> {
    eng.clear();
    eng.set_context(ctx, "", false);
    type_str(eng, input);
    eng.candidates(max).into_iter().map(|c| c.text).collect()
}

#[test]
fn field_text_digit_separator_survives_changed_and_clears_on_external_non_digit() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: true,
    });
    assert!(base.available());
    let s = Settings {
        full_width_punctuation: Some(true),
        ..Settings::default()
    };
    base.apply_settings(&s, true);

    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 1;
    zh_paths.synchronous = true;
    zh_paths.field_text = true;
    let mut eng = with_chinese_model(base, zh_paths, None);
    eng.set_field(Field::Text);

    eng.set_context("你", "", false);
    assert!(!eng.key(&Key::press(b'1' as u32, 0)));
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), ".");

    assert!(!eng.key(&Key::press(b'1' as u32, 0)));
    eng.set_context("你1", "", false);
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), ".");

    assert!(!eng.key(&Key::press(b'1' as u32, 0)));
    eng.set_context("你1$", "", false);
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), "。");

    assert!(!eng.key(&Key::press(b'1' as u32, 0)));
    eng.set_context("你1.", "", false);
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), "。");
}

#[test]
fn zoulaizhe_typo_recovery_and_abbreviations() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: true,
    });
    assert!(base.available());
    let s = Settings {
        page_size: 6,
        ..Settings::default()
    };
    base.apply_settings(&s, true);

    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 1;
    zh_paths.synchronous = true;
    let mut eng = with_chinese_model(base, zh_paths, None);

    let zlz = query_eng(&mut *eng, "", "zoulaizhe", 10);
    assert!(zlz.len() >= 2);
    assert!(!zlz.iter().any(|x| x == "走来走去"), "{zlz:?}");
    assert!(zlz[0] == "走来这" || zlz[0] == "走来着", "{zlz:?}");
    assert!(zlz.iter().any(|x| x == "走来着"), "{zlz:?}");

    let wbxq = query_eng(&mut *eng, "", "wobuxingqu", 10);
    assert_eq!(wbxq[0], "我不想去", "{wbxq:?}");

    let ykyh = query_eng(&mut *eng, "", "youkuaiyoouhao", 10);
    assert_eq!(ykyh[0], "又快又好", "{ykyh:?}");

    let zm = query_eng(&mut *eng, "", "zm", 10);
    assert!(zm.iter().any(|x| x == "怎么"), "{zm:?}");
    let zdl = query_eng(&mut *eng, "", "zdl", 10);
    assert!(zdl.iter().any(|x| x == "知道了"), "{zdl:?}");
    let ranh = query_eng(&mut *eng, "", "ranh", 10);
    assert_eq!(ranh[0], "然后", "{ranh:?}");
}

#[test]
fn repeated_typing_after_cancel_is_deterministic() {
    let texts = |e: &mut dyn Engine| -> Vec<String> {
        e.candidates(10).into_iter().map(|c| c.text).collect()
    };

    for pc in [true, false] {
        for use_escape in [true, false] {
            let mut base = make_pinyin(&PinyinPaths {
                dict_file: zh_dict(),
                dict_offset: 0,
                dict_length: 0,
                user_dir: String::new(),
                touch: !pc,
            });
            assert!(base.available());
            let s = Settings {
                page_size: 6,
                ..Settings::default()
            };
            base.apply_settings(&s, true);

            let mut zh_paths = ChineseModelPaths {
                model: zh_model(),
                ..Default::default()
            };
            zh_paths.threads = 1;
            zh_paths.synchronous = true;
            zh_paths.next_words = !pc;
            zh_paths.field_text = !pc;
            zh_paths.polling = !pc;
            let mut eng = with_chinese_model(base, zh_paths, None);

            for word in ["zoulaizhe", "womendouqu", "dazhihuijia"] {
                let mut baseline: Vec<Vec<String>> = vec![Vec::new(); word.len()];
                for rep in 0..3 {
                    for (i, b) in word.bytes().enumerate() {
                        eng.key(&Key::press(b as u32, 0));
                        let cur = texts(&mut *eng);
                        if rep == 0 {
                            baseline[i] = cur;
                        } else {
                            assert_eq!(
                                cur,
                                baseline[i],
                                "pc={pc} esc={use_escape} word={word} prefix={} rep={rep}",
                                &word[..=i]
                            );
                        }
                    }
                    if use_escape {
                        eng.key(&Key::press(keysym::ESCAPE, 0));
                    } else {
                        for _ in 0..word.len() {
                            eng.key(&Key::press(keysym::BACK_SPACE, 0));
                        }
                    }
                    assert!(!eng.composing());
                }
            }
        }
    }

    // Async multi-thread (threads=4) with realistic keystroke cadence triggering mid-beam stale aborts.
    {
        let mut base = make_pinyin(&PinyinPaths {
            dict_file: zh_dict(),
            dict_offset: 0,
            dict_length: 0,
            user_dir: String::new(),
            touch: false,
        });
        assert!(base.available());
        let s = Settings {
            page_size: 6,
            ..Settings::default()
        };
        base.apply_settings(&s, true);

        let mut zh_paths = ChineseModelPaths {
            model: zh_model(),
            ..Default::default()
        };
        zh_paths.threads = 4;
        zh_paths.next_words = false;
        zh_paths.field_text = false;
        zh_paths.polling = false;
        let readies = Arc::new(Mutex::new(0usize));
        let r_clone = readies.clone();
        let mut eng = with_chinese_model(
            base,
            zh_paths,
            Some(Box::new(move || {
                *r_clone.lock().unwrap() += 1;
            })),
        );
        let wait_idle = |e: &mut dyn Engine| {
            for _ in 0..1000 {
                if !e.updating() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(15));
        };
        eng.key(&Key::press(b'a' as u32, 0));
        wait_idle(&mut *eng);
        eng.key(&Key::press(keysym::ESCAPE, 0));
        wait_idle(&mut *eng);

        for word in ["zoulaizhe", "erbaiershiergerenle"] {
            let mut baseline = Vec::new();
            for rep in 0..4 {
                let wait_each = rep == 0 || rep == 3;
                let delay_ms = if rep == 2 { 10 } else { 0 };
                for b in word.bytes() {
                    eng.key(&Key::press(b as u32, 0));
                    if wait_each {
                        wait_idle(&mut *eng);
                    } else if delay_ms > 0 {
                        std::thread::sleep(Duration::from_millis(delay_ms));
                    }
                }
                wait_idle(&mut *eng);
                let cur = texts(&mut *eng);
                if rep == 0 {
                    baseline = cur;
                } else {
                    assert_eq!(cur, baseline, "async word={word} rep={rep}");
                }
                if rep % 2 == 0 {
                    eng.key(&Key::press(keysym::ESCAPE, 0));
                } else {
                    for _ in 0..word.len() {
                        eng.key(&Key::press(keysym::BACK_SPACE, 0));
                    }
                }
                wait_idle(&mut *eng);
            }
        }
    }
}

#[test]
fn dominated_sentence_clones_deferred_below_prefixes() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: false,
    });
    assert!(base.available());
    let s = Settings {
        page_size: 6,
        ..Settings::default()
    };
    base.apply_settings(&s, true);

    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 1;
    zh_paths.synchronous = true;
    zh_paths.next_words = false;
    zh_paths.field_text = false;
    let mut eng = with_chinese_model(base, zh_paths, None);

    let query = |e: &mut dyn Engine, input: &str, max: i32| -> Vec<String> {
        e.clear();
        type_str(e, input);
        e.candidates(max).into_iter().map(|c| c.text).collect()
    };

    let sd6 = query(&mut *eng, "shoudongfugaianzhuang", 6);
    let sd = query(&mut *eng, "shoudongfugaianzhuang", 24);
    assert!(sd6.len() >= 6);
    assert!(sd.len() >= sd6.len());
    for i in 0..sd6.len() {
        assert_eq!(sd6[i], sd[i], "paging shifted index {i}");
    }
    assert_eq!(sd[0], "手动覆盖安装", "{sd:?}");
    assert_eq!(sd[1], "手动", "{sd:?}");
    for i in 0..6 {
        assert_ne!(sd[i], "手动复盖安装", "{sd:?}");
        assert_ne!(sd[i], "手动扶盖安装", "{sd:?}");
    }

    let rq6 = query(&mut *eng, "ranqifeizhangjia", 6);
    let rq = query(&mut *eng, "ranqifeizhangjia", 24);
    assert!(rq6.len() >= 6);
    for i in 0..rq6.len() {
        assert_eq!(rq6[i], rq[i]);
    }
    assert_eq!(rq[0], "燃气费涨价", "{rq:?}");
    assert_eq!(rq[1], "燃气费", "{rq:?}");
    assert_eq!(rq[2], "燃气", "{rq:?}");
    for i in 0..6 {
        assert_ne!(rq[i], "燃气飞长假", "{rq:?}");
        assert_ne!(rq[i], "燃气肺胀钾", "{rq:?}");
    }

    let dz = query(&mut *eng, "dazhihuijia", 14);
    assert!(dz.iter().take(3).any(|x| x == "大指挥家"), "{dz:?}");

    let yj = query(&mut *eng, "wodeyanjingbujianle", 14);
    assert!(yj.iter().take(3).any(|x| x == "我的眼镜不见了"), "{yj:?}");

    let xc = query(&mut *eng, "kenenghaishiyaoxiangchujici", 14);
    assert!(
        xc.iter().take(5).any(|x| x == "可能还是要相处几次"),
        "{xc:?}"
    );

    eng.set_context(
        "张雪峰去世消息证实后，互联网上曾受过他指导服务的很多毕业学生表示哀悼，也有意见不合的网友开“",
        "",
        false,
    );
    let nc = query(&mut *eng, "nicaiwanxiao", 14);
    assert!(nc.iter().take(5).any(|x| x == "尼采玩笑"), "{nc:?}");
}

#[test]
fn transposed_pinyin_huangmen_surfaces_word_and_first_syllable() {
    for touch in [false, true] {
        let tmp = TempDir::new(if touch { "773-t" } else { "773-p" });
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
            ..Settings::default()
        };
        base.apply_settings(&s, true);

        let mut zh_paths = ChineseModelPaths {
            model: zh_model(),
            next_words: touch,
            ..Default::default()
        };
        zh_paths.threads = 1;
        zh_paths.synchronous = true;
        let mut eng = with_chinese_model(base, zh_paths, None);
        eng.apply_settings(&s, true);

        for (typed, want_pre) in [
            ("huangmen", "huang men"),
            ("huagnmen", "huagn men"),
            ("haungmen", "haung men"),
        ] {
            let alone = query_eng(&mut *eng, "", typed, 12);
            assert_eq!(eng.preedit().text(), want_pre, "touch={touch} in={typed}");
            assert!(alone.len() >= 6);
            assert!(
                alone.iter().take(6).any(|x| x == "黄焖"),
                "touch={touch} in={typed} {alone:?}"
            );
            let huang_pos = alone
                .iter()
                .take(6)
                .position(|x| x == "黄")
                .unwrap_or_else(|| {
                    panic!("touch={touch} in={typed} missing 黄 in top6: {alone:?}")
                });
            for scrap in ["话", "花", "画", "哈"] {
                if let Some(sp) = rank_of(&alone, scrap) {
                    assert!(huang_pos < sp, "touch={touch} in={typed} scrap={scrap}");
                }
            }

            let with_ctx = query_eng(&mut *eng, "我吃", typed, 12);
            assert_eq!(eng.preedit().text(), want_pre);
            assert_eq!(with_ctx[0], "黄焖", "touch={touch} in={typed} {with_ctx:?}");
        }

        assert_eq!(query_eng(&mut *eng, "", "zuhiou", 12)[0], "最后");
        assert_eq!(query_eng(&mut *eng, "", "wanershiuji", 12)[0], "玩儿手机");
        assert_eq!(query_eng(&mut *eng, "", "kauishi", 12)[0], "开始");

        eng.clear();
        eng.set_context("", "", false);
        type_str(&mut *eng, "huagnmen");
        let list = eng.candidates(6);
        let hm_idx = list.iter().position(|c| c.text == "黄焖").unwrap() as i32;
        eng.select_at(hm_idx);
        assert_eq!(eng.take_commit(), "黄焖");
        assert_eq!(query_eng(&mut *eng, "", "huangmen", 12)[0], "黄焖");
        assert_eq!(query_eng(&mut *eng, "", "haungmen", 12)[0], "黄焖");
    }
}

#[test]
fn unified_scoring_fuzzy_guard_one_two_and_clone_hygiene() {
    for touch in [false, true] {
        let mut base = make_pinyin(&PinyinPaths {
            dict_file: zh_dict(),
            dict_offset: 0,
            dict_length: 0,
            user_dir: String::new(),
            touch,
        });
        assert!(base.available());
        let mut s = Settings {
            page_size: 6,
            fuzzy_pinyin: 0,
            ..Settings::default()
        };
        base.apply_settings(&s, false);

        let mut zh_paths = ChineseModelPaths {
            model: zh_model(),
            next_words: touch,
            ..Default::default()
        };
        zh_paths.threads = 1;
        zh_paths.synchronous = true;
        let mut eng = with_chinese_model(base, zh_paths, None);
        eng.apply_settings(&s, false);

        // 1. Fuzzy OFF
        let zw_off = query_eng(&mut *eng, "", "zouwei", 12);
        assert!(rank_of(&zw_off, "走位").unwrap() < 3, "{zw_off:?}");
        assert!(rank_of(&zw_off, "周围").is_none(), "{zw_off:?}");
        assert!(rank_of(&zw_off, "作为").is_none(), "{zw_off:?}");

        let ds = query_eng(&mut *eng, "", "doushao", 12);
        assert_eq!(ds[0], "都少", "{ds:?}");
        assert!(rank_of(&ds, "多少").is_none(), "{ds:?}");

        let sx = query_eng(&mut *eng, "", "suanxiang", 12);
        assert_eq!(sx[0], "蒜香", "{sx:?}");
        assert!(rank_of(&sx, "双向").is_none(), "{sx:?}");
        assert_eq!(query_eng(&mut *eng, "", "saunxiang", 12)[0], "蒜香");

        let ca = query_eng(&mut *eng, "", "changan", 12);
        assert_eq!(ca[0], "长安", "{ca:?}");
        assert!(rank_of(&ca, "长按").unwrap() < 6, "{ca:?}");
        assert!(rank_of(&ca, "长安南").is_none(), "{ca:?}");

        let zs_off = query_eng(&mut *eng, "", "zishi", 12);
        assert_eq!(zs_off[0], "姿势");
        assert!(rank_of(&zs_off, "只是").is_none());
        assert!(rank_of(&zs_off, "知识").is_none());

        let gs_off = query_eng(&mut *eng, "", "gongshi", 12);
        assert!(rank_of(&gs_off, "公式").unwrap() < 2);
        assert!(rank_of(&gs_off, "公司").is_none());

        assert_eq!(query_eng(&mut *eng, "", "zidao", 12)[0], "自导");
        assert!(rank_of(&query_eng(&mut *eng, "", "zidao", 12), "知道").is_none());
        assert_eq!(query_eng(&mut *eng, "", "zuyi", 12)[0], "足以");
        assert!(rank_of(&query_eng(&mut *eng, "", "zuyi", 12), "注意").is_none());
        assert!(rank_of(&query_eng(&mut *eng, "", "yijin", 12), "已经").is_none());
        assert!(rank_of(&query_eng(&mut *eng, "", "sijian", 12), "时间").is_none());
        assert_eq!(query_eng(&mut *eng, "", "sanban", 12)[0], "三班");
        assert!(rank_of(&query_eng(&mut *eng, "", "sanban", 12), "上班").is_none());

        let xh = query_eng(&mut *eng, "", "xihua", 12);
        assert!(not_in_top_3(&xh, "喜欢"), "{xh:?}");
        assert!(not_in_top_3(
            &query_eng(&mut *eng, "", "wozidaole", 12),
            "我知道了"
        ));

        // 2. 3-syllable 1+2 diversity & clone deferral
        assert_eq!(query_eng(&mut *eng, "", "xiaoxiaren", 12)[0], "小虾仁");
        assert_eq!(query_eng(&mut *eng, "我想吃", "daxiaren", 12)[0], "大虾仁");
        let dxr_alone = query_eng(&mut *eng, "", "daxiaren", 12);
        assert!(rank_of(&dxr_alone, "大虾仁").unwrap() < 6, "{dxr_alone:?}");

        let ckj = query_eng(&mut *eng, "", "cunkuanji", 12);
        assert_eq!(ckj[0], "存款机", "{ckj:?}");
        let ck_prefix = rank_of(&ckj, "存款").unwrap();
        assert!(ck_prefix < 4, "{ckj:?}");
        if let Some(bad) = rank_of(&ckj, "存款记") {
            assert!(ck_prefix < bad);
        }

        let rqf = query_eng(&mut *eng, "", "ranqifei", 12);
        assert_eq!(rqf[0], "燃气费", "{rqf:?}");
        assert_eq!(rqf[1], "燃气", "{rqf:?}");

        // 3. Fuzzy ON
        s.fuzzy_pinyin = fuzzy::ALL;
        eng.apply_settings(&s, false);
        assert_eq!(query_eng(&mut *eng, "", "zidao", 12)[0], "知道");
        assert_eq!(query_eng(&mut *eng, "", "zuyi", 12)[0], "注意");
        assert_eq!(query_eng(&mut *eng, "", "sijian", 12)[0], "时间");
        assert_eq!(query_eng(&mut *eng, "", "yijin", 12)[0], "已经");
        assert_eq!(query_eng(&mut *eng, "", "sanban", 12)[0], "上班");
        assert_eq!(query_eng(&mut *eng, "", "wozidaole", 12)[0], "我知道了");

        assert!(rank_of(&query_eng(&mut *eng, "", "zishi", 12), "姿势").unwrap() < 3);
        assert!(rank_of(&query_eng(&mut *eng, "", "gongshi", 12), "公式").unwrap() < 3);
        assert!(rank_of(&query_eng(&mut *eng, "", "sishi", 12), "四十").unwrap() < 2);
        let zw_on = query_eng(&mut *eng, "", "zouwei", 12);
        assert_eq!(zw_on[0], "周围", "{zw_on:?}");
        assert!(rank_of(&zw_on, "走位").unwrap() < 3, "{zw_on:?}");
    }
}

#[test]
fn multi_word_fuzzy_off_and_compound_protection() {
    for touch in [false, true] {
        let tmp = TempDir::new(if touch { "mw-t" } else { "mw-p" });
        let mut base = make_pinyin(&PinyinPaths {
            dict_file: zh_dict(),
            dict_offset: 0,
            dict_length: 0,
            user_dir: tmp.str(),
            touch,
        });
        assert!(base.available());
        let mut s = Settings {
            page_size: 6,
            fuzzy_pinyin: 0,
            ..Settings::default()
        };
        base.apply_settings(&s, true);

        let mut zh_paths = ChineseModelPaths {
            model: zh_model(),
            next_words: touch,
            ..Default::default()
        };
        zh_paths.threads = 1;
        zh_paths.synchronous = true;
        let mut eng = with_chinese_model(base, zh_paths, None);
        eng.apply_settings(&s, true);

        let sxpg = query_eng(&mut *eng, "", "suanxiangpaigu", 12);
        assert_eq!(sxpg[0], "蒜香排骨", "{sxpg:?}");
        assert!(not_in_top_3(&sxpg, "双向排骨"));
        assert!(not_in_top_3(&sxpg, "双向排股"));

        let zwhh = query_eng(&mut *eng, "", "zouweihenhao", 12);
        assert_eq!(zwhh[0], "走位很好", "{zwhh:?}");
        assert!(not_in_top_3(&zwhh, "周围很好"));
        if touch {
            assert!(not_in_top_3(&zwhh, "作为很好"));
        } else {
            assert!(
                rank_of(&zwhh, "作为很好").is_none_or(|r| r >= 2),
                "{zwhh:?}"
            );
        }

        let msx = query_eng(&mut *eng, "", "maisuanxiang", 12);
        assert!(rank_of(&msx, "买蒜香").unwrap() < 2, "{msx:?}");
        assert!(not_in_top_3(&msx, "买双险"));

        let cayx = query_eng(&mut *eng, "", "changanyixia", 12);
        assert!(not_in_top_3(&cayx, "长安以西"));

        let sxjc = query_eng(&mut *eng, "", "suanxiangjichi", 12);
        assert!(rank_of(&sxjc, "蒜香鸡翅").unwrap() < 3, "{sxjc:?}");
        assert_eq!(
            query_eng(&mut *eng, "我想吃", "suanxiangjichi", 12)[0],
            "蒜香鸡翅"
        );
        assert!(not_in_top_3(&sxjc, "双向继持"));
        assert!(not_in_top_3(&sxjc, "双向继次"));
        assert!(not_in_top_3(&sxjc, "双向继齿"));

        let rqfzl = query_eng(&mut *eng, "", "ranqifeizhangjiale", 12);
        assert_eq!(rqfzl[0], "燃气费涨价了", "{rqfzl:?}");
        assert!(not_in_top_3(&rqfzl, "让起飞涨价了"));
        assert!(not_in_top_3(&rqfzl, "让其非张家乐"));

        let dzyz = query_eng(&mut *eng, "", "diaozhenyanzhong", 12);
        assert!(not_in_top_3(&dzyz, "调整严重"));
        assert!(rank_of(&dzyz, "掉帧严重").is_some());

        let wzdl_off = query_eng(&mut *eng, "", "wozidaole", 12);
        assert!(not_in_top_3(&wzdl_off, "我知道了"));

        let cf = query_eng(&mut *eng, "", "womenyiqiqucifan", 12);
        assert_eq!(cf[0], "我们一起去吃饭", "{cf:?}");

        let jttq = query_eng(&mut *eng, "", "jintiantianqizenhao", 12);
        assert!(rank_of(&jttq, "今天天气真好").is_none(), "{jttq:?}");

        assert_eq!(
            query_eng(&mut *eng, "", "tagangcaizouweihenfengsao", 12)[0],
            "他刚才走位很风骚"
        );
        assert_eq!(
            query_eng(&mut *eng, "", "pinduoduokanjia", 12)[0],
            "拼多多砍价"
        );
        assert_eq!(query_eng(&mut *eng, "", "yangzhiganlu", 12)[0], "杨枝甘露");
        assert_eq!(
            query_eng(&mut *eng, "我想买一杯", "yangzhiganlu", 12)[0],
            "杨枝甘露"
        );
        assert!(
            rank_of(
                &query_eng(&mut *eng, "", "bingzhenyangzhiganlu", 12),
                "冰镇杨枝甘露"
            )
            .unwrap()
                < 2
        );
        assert_eq!(query_eng(&mut *eng, "", "shiqinghuayi", 12)[0], "诗情画意");
        assert_eq!(
            query_eng(
                &mut *eng,
                "最后还有夕阳下我们一群人在游乐园被发现带走的一个比较",
                "shiqinghuayi",
                12
            )[0],
            "诗情画意"
        );
        assert_eq!(
            query_eng(&mut *eng, "这里风景很美很", "shiqinghuayi", 12)[0],
            "诗情画意"
        );
        assert!(not_on_page_1(&sxpg, "双向排骨", 6));
        assert!(not_on_page_1(&zwhh, "周围很好", 6));
        assert!(not_on_page_1(&rqfzl, "让起飞涨价了", 6));

        let zhon_part = query_eng(&mut *eng, "", "woxiangzhon", 12);
        assert!(
            zhon_part.iter().any(|t| t.starts_with("我想中")),
            "{zhon_part:?}"
        );

        let sxdxr_cold = query_eng(&mut *eng, "", "suanxiangdaxiaren", 12);
        assert!(not_in_top_3(&sxdxr_cold, "双向打下人"));
        assert!(rank_of(&sxdxr_cold, "蒜香大虾仁").is_some());
        assert_eq!(
            query_eng(&mut *eng, "我想吃", "suanxiangdaxiaren", 12)[0],
            "蒜香大虾仁"
        );

        eng.clear();
        eng.set_context("我想吃", "", false);
        type_str(&mut *eng, "daxiaren");
        let dxr_idx = eng
            .candidates(6)
            .iter()
            .position(|c| c.text == "大虾仁")
            .unwrap() as i32;
        eng.select_at(dxr_idx);
        assert_eq!(eng.take_commit(), "大虾仁");

        let sxdxr = query_eng(&mut *eng, "", "suanxiangdaxiaren", 12);
        assert_eq!(sxdxr[0], "蒜香大虾仁", "{sxdxr:?}");
        assert!(not_in_top_3(&sxdxr, "双向打下人"));

        // Fuzzy ON
        s.fuzzy_pinyin = fuzzy::Z_ZH;
        eng.apply_settings(&s, false);
        assert_eq!(query_eng(&mut *eng, "", "wozidaole", 12)[0], "我知道了");

        s.fuzzy_pinyin = fuzzy::ALL;
        eng.apply_settings(&s, false);
        assert_eq!(
            query_eng(&mut *eng, "", "suanxiangpaigu", 12)[0],
            "蒜香排骨"
        );
        assert!(not_in_top_3(
            &query_eng(&mut *eng, "", "suanxiangjichi", 12),
            "双向继持"
        ));
        assert_eq!(
            query_eng(&mut *eng, "我想吃", "suanxiangjichi", 12)[0],
            "蒜香鸡翅"
        );
        assert_eq!(query_eng(&mut *eng, "", "sanban", 12)[0], "上班");
        assert_eq!(query_eng(&mut *eng, "", "wozidaole", 12)[0], "我知道了");
        assert!(rank_of(&query_eng(&mut *eng, "", "zouweihenhao", 12), "走位很好").unwrap() < 3);

        let tsx = query_eng(&mut *eng, "", "tushuguanxinjinhenduoshu", 12);
        if touch {
            assert!(rank_of(&tsx, "图书馆新进很多书").unwrap() < 2, "{tsx:?}");
        } else {
            assert_eq!(tsx[0], "图书馆新进很多书", "{tsx:?}");
        }

        let zjz = query_eng(&mut *eng, "", "zijizuodefanzuixiang", 12);
        assert!(
            zjz.iter()
                .take(5)
                .filter(|x| x.starts_with("自己做的犯罪"))
                .count()
                < 5
        );
        assert!(rank_of(&zjz, "自己").unwrap() < 7, "{zjz:?}");

        // 9-key LM rescoring
        s.fuzzy_pinyin = 0;
        eng.apply_settings(&s, false);
        eng.set_keys(Keys::NineKey, false);
        assert_eq!(query_eng(&mut *eng, "", "7426526", 12)[0], "烧烤");
        assert_eq!(query_eng(&mut *eng, "", "624224", 12)[0], "买菜");
        assert_eq!(query_eng(&mut *eng, "", "72674334", 12)[0], "燃气费");
        assert_eq!(query_eng(&mut *eng, "", "924624", 12)[0], "外卖");
        assert_eq!(query_eng(&mut *eng, "", "64326", 12)[0], "米饭");
        assert_eq!(query_eng(&mut *eng, "", "9422652", 12)[0], "医保卡");
        assert_eq!(
            query_eng(&mut *eng, "我们今天去北京", "58968", 12)[0],
            "旅游"
        );
        eng.set_keys(Keys::Letters, false);

        // Multi-segment commit learns 2+ char spans
        eng.apply_settings(&s, true);
        eng.clear();
        eng.set_context("", "", false);
        type_str(&mut *eng, "shiqinghuayidechangjing");
        let sq_idx = eng
            .candidates(30)
            .iter()
            .position(|c| c.text == "诗情画意")
            .unwrap() as i32;
        eng.select_at(sq_idx);
        assert!(eng.composing());
        while eng.composing() {
            assert!(!eng.candidates(6).is_empty());
            eng.select_at(0);
        }
        assert!(eng.take_commit().starts_with("诗情画意"));
        eng.set_context("", "", false);
        type_str(&mut *eng, "shiqinghuayi");
        let rec = eng.candidates(4);
        assert_eq!(rec[0].text, "诗情画意");
        assert!(rec[0].learned);
    }
}

#[test]
fn traditional_uses_built_in_dict_tables() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: false,
    });
    assert!(base.available());
    base.apply_settings(&Settings::default(), false);
    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 1;
    zh_paths.synchronous = true;
    let mut eng = with_chinese_model(base, zh_paths, None);
    eng.set_alternate(true);

    type_str(&mut *eng, "toufa");
    let l: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
    assert!(l.iter().any(|x| x == "頭髮"), "{l:?}");
    assert!(!l.iter().any(|x| x == "頭發"), "{l:?}");

    eng.clear();
    eng.set_context("今天天氣很", "", false);
    let next: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
    assert!(next.iter().any(|x| x == "好"), "{next:?}");
}

#[test]
fn cn_en_hybrids_stay_first_and_no_passthrough_mashups() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: true,
    });
    assert!(base.available());
    base.apply_settings(&Settings::default(), false);
    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 1;
    zh_paths.synchronous = true;
    let mut eng = with_chinese_model(base, zh_paths, None);

    let has_lower_ascii = |s: &str| s.bytes().any(|b| b.is_ascii_lowercase());

    let txu = query_eng(&mut *eng, "", "txu", 15);
    assert_eq!(txu[0], "T恤", "{txu:?}");
    assert_eq!(eng.preedit().text(), "txu");
    assert!(txu.iter().all(|c| !has_lower_ascii(c)));
    eng.key(&Key::press(b' ' as u32, 0));
    assert_eq!(eng.take_commit(), "T恤");

    for (input, want) in [
        ("agu", "A股"),
        ("bchao", "B超"),
        ("kge", "K歌"),
        ("ptu", "P图"),
        ("cpan", "C盘"),
        ("upan", "U盘"),
        ("vxin", "V信"),
        ("xguang", "X光"),
    ] {
        let list = query_eng(&mut *eng, "", input, 15);
        assert_eq!(list[0], want, "input={input} {list:?}");
        assert!(list.iter().all(|c| !has_lower_ascii(c)));
    }

    assert_ne!(query_eng(&mut *eng, "", "kren", 15)[0], "K人");
    assert_eq!(query_eng(&mut *eng, "", "pmin", 15)[0], "平民");
    assert_ne!(query_eng(&mut *eng, "", "gdian", 15)[0], "G点");
    assert_ne!(query_eng(&mut *eng, "", "kfen", 15)[0], "K粉");

    assert!(rank_of(&query_eng(&mut *eng, "", "nia", 6), "你啊").unwrap() < 4);
    assert!(rank_of(&query_eng(&mut *eng, "", "hai'a", 6), "还啊").unwrap() < 4);

    assert_eq!(query_eng(&mut *eng, "", "bilibili", 15)[0], "哔哩哔哩");
    let ai = query_eng(&mut *eng, "", "ai", 15);
    assert_ne!(ai[0], "AI");
    assert!(rank_of(&ai, "爱").unwrap() < 2);
    assert_eq!(query_eng(&mut *eng, "", "bug", 15)[0], "不过");
    assert_eq!(query_eng(&mut *eng, "", "aq", 15)[0], "安全");
    let sj = query_eng(&mut *eng, "哇，那天放", "sj", 15);
    assert!(!sj[0].contains(':'), "{sj:?}");
}

#[test]
fn partial_pick_keeps_zh_lm_active_with_locked_prefix_context() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: false,
    });
    assert!(base.available());
    base.apply_settings(&Settings::default(), true);

    let last_dump: Arc<Mutex<Option<ChineseRankDump>>> = Arc::new(Mutex::new(None));
    let dump_sink = last_dump.clone();
    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 2;
    zh_paths.synchronous = true;
    zh_paths.next_words = false;
    zh_paths.field_text = false;
    zh_paths.polling = false;
    zh_paths.on_dump = Some(Arc::new(move |d| {
        *dump_sink.lock().unwrap() = Some(d.clone());
    }));
    let mut eng = with_chinese_model(base, zh_paths, None);

    type_str(&mut *eng, "zhongguoshoudu");
    let full = eng.candidates(12);
    let partial_idx = full.iter().position(|c| c.text == "中国").unwrap() as i32;
    *last_dump.lock().unwrap() = None;
    eng.select_at(partial_idx);
    assert!(eng.composing());

    let d = last_dump
        .lock()
        .unwrap()
        .clone()
        .expect("dump not captured");
    assert!(d.ranked, "zh_lm must remain active after partial pick!");
    assert!(!d.alone, "locked prefix 中国 must supply Han context");
    assert_eq!(d.syllables, 2);

    let rem = eng.candidates(6);
    assert_eq!(rem[0].text, "首都");
    eng.select_at(0);
    assert_eq!(eng.take_commit(), "中国首都");
    assert!(!eng.composing());
}

#[test]
fn pc_candidate_length_ordering_monotonic_across_pages() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: false,
    });
    assert!(base.available());
    let s = Settings {
        page_size: 6,
        fuzzy_pinyin: 0,
        emoji: Some(false),
        ..Settings::default()
    };
    base.apply_settings(&s, false);

    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 2;
    zh_paths.synchronous = true;
    zh_paths.next_words = false;
    zh_paths.field_text = false;
    zh_paths.polling = false;
    let mut eng = with_chinese_model(base, zh_paths, None);
    eng.apply_settings(&s, false);

    for input in [
        "ceshi",
        "nihaoma",
        "daxiaren",
        "weijianwei",
        "cunkuanji",
        "ranqifei",
        "zhongguoren",
        "shoudongfugaianzhuang",
        "ranqifeizhangjia",
        "diaozhenyanzhong",
        "doushao",
        "zouwei",
        "jintiantianqizenhao",
    ] {
        eng.clear();
        type_str(&mut *eng, input);
        let cands = eng.candidates(30);
        assert!(!cands.is_empty(), "{input}");
        let mut prev = cp_count(&cands[0].text);
        for (i, c) in cands.iter().enumerate().skip(1) {
            let len = cp_count(&c.text);
            assert!(
                len <= prev,
                "in={input} length increased at {i}: {} ({prev}) -> {} ({len})",
                cands[i - 1].text,
                c.text
            );
            prev = len;
        }
        if input == "jintiantianqizenhao" {
            for c in cands.iter().take(6) {
                assert_ne!(c.text, "今天天气真好");
            }
        }
    }

    eng.clear();
    type_str(&mut *eng, "xianshi");
    assert_eq!(eng.candidates(12)[0].text, "显示");
}

#[test]
fn touch_candidate_window_prefix_consistent_between_33_and_128() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: true,
    });
    assert!(base.available());
    let s = Settings {
        page_size: 6,
        fuzzy_pinyin: 0,
        ..Settings::default()
    };
    base.apply_settings(&s, false);

    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 2;
    zh_paths.synchronous = true;
    zh_paths.next_words = true;
    zh_paths.field_text = true;
    let mut eng = with_chinese_model(base, zh_paths, None);
    eng.apply_settings(&s, false);

    let mut checked_32 = 0usize;
    for input in [
        "nihao",
        "women",
        "zouwei",
        "doushao",
        "xihua",
        "suanxiang",
        "ceshi",
        "jintiantianqizenhao",
        "jiwuchuzhu",
    ] {
        eng.clear();
        type_str(&mut *eng, input);
        let small = eng.candidates(33);
        let full = eng.candidates(128);
        assert!(!full.is_empty(), "{input}");
        if full.len() >= 32 {
            assert!(
                small.len() >= 32,
                "in={input} truncated small={} when full={}",
                small.len(),
                full.len()
            );
            checked_32 += 1;
        } else {
            assert_eq!(
                small.len(),
                full.len(),
                "in={input} truncated small={} vs full={}",
                small.len(),
                full.len()
            );
        }
        let prefix = full.len().min(32);
        for i in 0..prefix {
            assert_eq!(
                small[i].text, full[i].text,
                "in={input} diverged at index {i}"
            );
        }
    }
    assert!(
        checked_32 > 0,
        "expected at least one query with >= 32 candidates"
    );
}

#[test]
fn deferred_candidates_do_not_truncate_paging_or_jiwuchuzhu_877() {
    // 1. PC mode
    {
        let mut base = make_pinyin(&PinyinPaths {
            dict_file: zh_dict(),
            dict_offset: 0,
            dict_length: 0,
            user_dir: String::new(),
            touch: false,
        });
        assert!(base.available());
        let mut s = Settings {
            page_size: 6,
            fuzzy_pinyin: 0,
            emoji: Some(false),
            ..Settings::default()
        };
        base.apply_settings(&s, false);

        let mut zh_paths = ChineseModelPaths {
            model: zh_model(),
            ..Default::default()
        };
        zh_paths.threads = 2;
        zh_paths.synchronous = true;
        zh_paths.next_words = false;
        zh_paths.field_text = false;
        zh_paths.polling = false;
        let mut eng = with_chinese_model(base, zh_paths, None);
        eng.apply_settings(&s, false);

        let walk_pages = |e: &mut dyn Engine| {
            let mut all = Vec::new();
            for pg in 0..40 {
                let p = e.page();
                assert!(!p.items.is_empty(), "empty page {pg}");
                if p.has_next {
                    assert_eq!(
                        p.items.len() as i32,
                        s.page_size,
                        "short non-final page {pg}"
                    );
                }
                all.extend(p.items);
                if !p.has_next {
                    break;
                }
                e.change_page(true);
            }
            all
        };

        type_str(&mut *eng, "jiwuchuzhu");
        assert_eq!(eng.preedit().text(), "ji wu chu zhu");
        let paged = walk_pages(&mut *eng);
        assert!(paged.len() > 100);
        let mut prev_len = cp_count(&paged[0].text);
        for (i, c) in paged.iter().enumerate().skip(1) {
            let len = cp_count(&c.text);
            assert!(len <= prev_len, "jiwuchuzhu length increased at {i}");
            prev_len = len;
        }
        for expected in [
            "机务处主",
            "机务处",
            "机务",
            "及",
            "吉",
            "鸡",
            "挤",
            "寄",
            "绩",
        ] {
            assert!(
                paged.iter().any(|c| c.text == expected),
                "missing candidate in PC page walk: {expected}"
            );
        }

        eng.clear();
        type_str(&mut *eng, "jiwuchuzhu");
        let pc33 = eng.candidates(33);
        let pc128 = eng.candidates(128);
        assert!(pc33.len() > 32);
        assert_eq!(paged.len(), pc128.len());
        for i in 0..32 {
            assert_eq!(pc33[i].text, pc128[i].text, "PC 33 vs 128 diverged at {i}");
        }

        let ji_idx = pc128.iter().position(|c| c.text == "吉").unwrap() as i32;
        eng.select_at(ji_idx);
        assert!(eng.composing());
        assert_eq!(eng.active_input(), "wuchuzhu");

        for input in [
            "shoudongfugaianzhuang",
            "ranqifeizhangjia",
            "nihaoma",
            "daxiaren",
            "jintiantianqizenhao",
        ] {
            eng.clear();
            type_str(&mut *eng, input);
            let w = walk_pages(&mut *eng);
            eng.clear();
            type_str(&mut *eng, input);
            let c128 = eng.candidates(128);
            assert_eq!(w.len(), c128.len(), "PC page walk truncated for {input}");
        }

        s.fuzzy_pinyin = fuzzy::Z_ZH;
        eng.apply_settings(&s, false);
        eng.clear();
        type_str(&mut *eng, "jiwuchuzhu");
        let fuzzy_paged = walk_pages(&mut *eng);
        assert!(fuzzy_paged.len() > 100);
        assert_eq!(fuzzy_paged[0].text, "吉屋出租");
        assert!(fuzzy_paged.iter().any(|c| c.text == "吉"));

        // trim() on Chinese engine keeps it fully functional
        eng.trim();
        eng.clear();
        type_str(&mut *eng, "jiwuchuzhu");
        assert_eq!(eng.candidates(6)[0].text, "吉屋出租");
    }

    // 2. Android / Touch mode
    {
        let mut base = make_pinyin(&PinyinPaths {
            dict_file: zh_dict(),
            dict_offset: 0,
            dict_length: 0,
            user_dir: String::new(),
            touch: true,
        });
        assert!(base.available());
        let mut s = Settings {
            page_size: 6,
            fuzzy_pinyin: 0,
            emoji: Some(false),
            ..Settings::default()
        };
        base.apply_settings(&s, false);

        let mut zh_paths = ChineseModelPaths {
            model: zh_model(),
            ..Default::default()
        };
        zh_paths.threads = 2;
        zh_paths.synchronous = true;
        zh_paths.next_words = true;
        zh_paths.field_text = true;
        let mut eng = with_chinese_model(base, zh_paths, None);
        eng.apply_settings(&s, false);

        type_str(&mut *eng, "jiwuchuzhu");
        let t33 = eng.candidates(33);
        let t128 = eng.candidates(128);
        assert!(t33.len() > 32);
        assert!(t128.len() > 100);
        for i in 0..32 {
            assert_eq!(t33[i].text, t128[i].text, "Touch 33 vs 128 diverged at {i}");
        }
        for expected in ["机务处", "机务", "吉", "挤", "寄", "绩"] {
            assert!(
                t128.iter().any(|c| c.text == expected),
                "missing candidate in Touch 128: {expected}"
            );
        }

        s.fuzzy_pinyin = fuzzy::Z_ZH;
        eng.apply_settings(&s, false);
        eng.clear();
        type_str(&mut *eng, "jiwuchuzhu");
        let tf33 = eng.candidates(33);
        let tf128 = eng.candidates(128);
        assert!(tf33.len() > 32);
        assert!(tf128.len() > 100);
        assert_eq!(tf33[0].text, "吉屋出租");
        assert!(tf128.iter().any(|c| c.text == "吉"));
    }
}

#[test]
fn real_model_keystroke_latency_spot_check() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: false,
    });
    assert!(base.available());
    base.apply_settings(&Settings::default(), false);

    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 2;
    zh_paths.synchronous = true;
    zh_paths.next_words = false;
    zh_paths.field_text = false;
    let mut eng = with_chinese_model(base, zh_paths, None);

    // Warmup
    let _ = query_eng(&mut *eng, "", "nihao", 6);

    let queries = [
        "nihao",
        "jintiantianqihenhao",
        "shoudongfugaianzhuang",
        "ranqifeizhangjiale",
        "jiwuchuzhu",
    ];
    let mut total_keys = 0usize;
    let t0 = Instant::now();
    for q in queries {
        eng.clear();
        for b in q.bytes() {
            eng.key(&Key::press(b as u32, 0));
            let _ = eng.candidates(6);
            total_keys += 1;
        }
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let per_key_ms = elapsed_ms / total_keys as f64;
    eprintln!(
        "[sebtype-pinyin] real-model sync LM spot-check: {total_keys} keystrokes in {elapsed_ms:.1} ms ({per_key_ms:.2} ms/key)"
    );
    assert!(total_keys > 0);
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

#[test]
fn spatial_touch_and_blowout_multichar_autocorrect_preserves_exact_rare() {
    let tmp = TempDir::new("spatial_blowout");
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
        fuzzy_pinyin: 0,
        emoji: Some(false),
        ..Settings::default()
    };
    base.apply_settings(&s, true);

    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 2;
    zh_paths.synchronous = true;
    let mut eng = with_chinese_model(base, zh_paths, None);
    eng.apply_settings(&s, true);

    // 1. Forward Layout through Chinese::set_layout -> PinyinEngine -> PinyinLattice.
    let layout = make_qwerty_layout();
    eng.set_layout(&layout);

    // 1a. `fongzuo`: tapping `f` near `d|f` border selects `动作`, near `f|g` border selects `工作`.
    let (fx, fy) = key_center(&layout, b'f');
    eng.clear();
    for (i, &b) in b"fongzuo".iter().enumerate() {
        let (cx, cy) = key_center(&layout, b);
        press_at(
            &mut *eng,
            b,
            if i == 0 { fx - 45 } else { cx },
            if i == 0 { fy } else { cy },
        );
    }
    let fong_d: Vec<String> = eng.candidates(6).into_iter().map(|c| c.text).collect();
    assert_eq!(fong_d[0], "动作", "{fong_d:?}");

    eng.clear();
    for (i, &b) in b"fongzuo".iter().enumerate() {
        let (cx, cy) = key_center(&layout, b);
        press_at(
            &mut *eng,
            b,
            if i == 0 { fx + 45 } else { cx },
            if i == 0 { fy } else { cy },
        );
    }
    let fong_g: Vec<String> = eng.candidates(6).into_iter().map(|c| c.text).collect();
    assert_eq!(fong_g[0], "工作", "{fong_g:?}");

    // 1b. `mingyian` with `y` tapped near `t|y` border -> `明天` at #1.
    let (yx, yy) = key_center(&layout, b'y');
    eng.clear();
    for (i, &b) in b"mingyian".iter().enumerate() {
        let (cx, cy) = key_center(&layout, b);
        press_at(
            &mut *eng,
            b,
            if i == 4 { yx - 43 } else { cx },
            if i == 4 { yy } else { cy },
        );
    }
    let ming: Vec<String> = eng.candidates(6).into_iter().map(|c| c.text).collect();
    assert_eq!(ming[0], "明天", "{ming:?}");

    // 1c. Dead-center taps on exact-protect words keep exact words at #1 with zero typo clutter.
    for (py, want, forbidden) in [
        ("zouwei", &["走位"][..], "周围"),
        ("doushao", &["都少"][..], "多少"),
        ("suanxiang", &["蒜香"][..], "双向"),
        ("gongshi", &["公式", "共识"][..], "公司"),
        ("zishi", &["姿势"][..], "只是"),
        ("zidao", &["自导"][..], "知道"),
        ("changan", &["长安", "长按"][..], "长安南"),
    ] {
        eng.clear();
        for &b in py.as_bytes() {
            let (cx, cy) = key_center(&layout, b);
            press_at(&mut *eng, b, cx, cy);
        }
        let cands: Vec<String> = eng.candidates(6).into_iter().map(|c| c.text).collect();
        assert!(
            want.contains(&cands[0].as_str()),
            "dead-center {py} failed: {cands:?}"
        );
        assert!(
            !cands.iter().take(3).any(|c| c == forbidden),
            "dead-center {py} hijacked by {forbidden}: {cands:?}"
        );
    }

    // 2. Blowout multi-char fixes rank #1 AND preserve the exact rare dictionary match
    //    immediately behind (rank 1, never evicted!).
    for (typed, fix_want, exact_preserve) in [
        ("jinyian", "今天", "金意庵"),
        ("xiezie", "谢谢", "写字儿"),
        ("xihuaj", "喜欢", "硒化镓"),
        ("jiansan", "简单", "建三"),
        ("sajia", "大家", "萨迦"),
        ("penghou", "朋友", "彭侯"),
        ("mana", "妈妈", "马纳"),
    ] {
        let cands = query_eng(&mut *eng, "", typed, 12);
        assert_eq!(
            cands[0], fix_want,
            "blowout fix failed for {typed}: {cands:?}"
        );
        assert_eq!(
            cands.get(1).map(String::as_str),
            Some(exact_preserve),
            "rare exact match {exact_preserve} must sit immediately behind {fix_want} on {typed}: {cands:?}"
        );
    }

    // 2b. Clean rare/protected exact words must NOT be hijacked by letter-omission fixes.
    for (typed, want) in [("xianzi", "仙子"), ("hunjing", "魂晶")] {
        let cands = query_eng(&mut *eng, "", typed, 6);
        assert_eq!(cands[0], want, "exact word {typed} hijacked: {cands:?}");
    }

    // 2c. Disabled-fuzzy extra-letter guard end-to-end: `shui` with fuzzy OFF must NOT surface `随`.
    let shui_cands = query_eng(&mut *eng, "", "shui", 6);
    assert!(
        !shui_cands.iter().any(|c| c == "随"),
        "shui with fuzzy OFF leaked disabled-fuzzy 随 onto page 1: {shui_cands:?}"
    );

    // 2d. Off-center clean taps (`xuhetong` with `x` at 0.36w, `zouweihenhao` off-center)
    //     preserve exact parses at #1 with zero page-1 flooding.
    let (xx, xy) = key_center(&layout, b'x');
    eng.clear();
    for (i, &b) in b"xuhetong".iter().enumerate() {
        let (cx, cy) = key_center(&layout, b);
        press_at(
            &mut *eng,
            b,
            if i == 0 { xx + 39 } else { cx },
            if i == 0 { xy } else { cy },
        );
    }
    let xu_cands: Vec<String> = eng.candidates(12).into_iter().map(|c| c.text).collect();
    assert!(
        xu_cands.iter().take(2).any(|c| c == "续合同"),
        "off-center xuhetong must preserve 续合同 in top 2: {xu_cands:?}"
    );
    assert!(
        matches!(xu_cands[0].as_str(), "需合同" | "续合同"),
        "off-center xuhetong top-1 must remain exact xu he tong: {xu_cands:?}"
    );
    for spam in ["血统", "学童", "须贺町"] {
        assert!(
            !xu_cands.iter().take(6).any(|c| c == spam),
            "off-center xuhetong flooded page 1 with {spam}: {xu_cands:?}"
        );
    }

    eng.clear();
    for (i, &b) in b"zouweihenhao".iter().enumerate() {
        let (cx, cy) = key_center(&layout, b);
        let dx = if i == 0 {
            39
        } else if i == 1 {
            -39
        } else {
            0
        };
        press_at(&mut *eng, b, cx + dx, cy);
    }
    let zou_cands: Vec<String> = eng.candidates(6).into_iter().map(|c| c.text).collect();
    assert_eq!(
        zou_cands[0], "走位很好",
        "off-center zouweihenhao: {zou_cands:?}"
    );

    // 2e. Mid-word `set_layout` geometry change before `pick()` refreshes revision & commits
    //     the exact candidate displayed at the picked index.
    eng.clear();
    for (i, &b) in b"mingyian".iter().enumerate() {
        let (cx, cy) = key_center(&layout, b);
        press_at(
            &mut *eng,
            b,
            if i == 4 { yx - 43 } else { cx },
            if i == 4 { yy } else { cy },
        );
    }
    let before_layout: Vec<String> = eng.candidates(6).into_iter().map(|c| c.text).collect();
    assert_eq!(before_layout[0], "明天", "{before_layout:?}");

    let landscape = Layout {
        width: 2400,
        height: 600,
        keys: layout
            .keys
            .iter()
            .map(|k| KeyRect {
                code: k.code,
                x: k.x * 2,
                y: k.y,
                width: k.width * 2,
                height: k.height,
            })
            .collect(),
    };
    eng.set_layout(&landscape);
    let after_layout: Vec<String> = eng.candidates(6).into_iter().map(|c| c.text).collect();
    assert!(!after_layout.is_empty());
    let expected_pick = after_layout[0].clone();
    eng.select_at(0);
    let committed = eng.take_commit();
    assert_eq!(
        committed, expected_pick,
        "mid-word set_layout desynced pick(0): shown={after_layout:?}, committed={committed:?}"
    );
    eng.set_layout(&layout);

    for (typed, want) in [
        ("nabuzhudao", "那不知道"),
        ("yuezaoyuegao", "越早越好"),
        ("nihsao", "你好"),
        ("mingtyian", "明天"),
    ] {
        let cands = query_eng(&mut *eng, "", typed, 12);
        assert_eq!(
            cands[0], want,
            "multi-char fix failed for {typed}: {cands:?}"
        );
    }

    // 3. Learned multi-character phrase typo recovery through full Chinese engine.
    eng.clear();
    eng.learn("sai bo da zi", "赛博打字");
    let learned_typo = query_eng(&mut *eng, "", "saibodazo", 8);
    assert!(
        rank_of(&learned_typo, "赛博打字").is_some_and(|r| r < 2),
        "expected learned phrase 赛博打字 in top-2 for saibodazo, got {learned_typo:?}"
    );
}

#[test]
fn long_input_over_64_letters_populates_rank_dump() {
    let dir = TempDir::new("zh_long_dump");
    let base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: dir.str(),
        touch: true,
    });
    let s = Settings {
        page_size: 6,
        fuzzy_pinyin: 0,
        ..Settings::default()
    };
    let dumps: Arc<Mutex<Vec<ChineseRankDump>>> = Arc::new(Mutex::new(Vec::new()));
    let dumps_cb = Arc::clone(&dumps);
    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 2;
    zh_paths.synchronous = true;
    zh_paths.on_dump = Some(Arc::new(move |d: &ChineseRankDump| {
        dumps_cb.lock().unwrap().push(d.clone());
    }));
    let mut eng = with_chinese_model(base, zh_paths, None);
    eng.apply_settings(&s, true);

    // 68 letters (> MAX_LETTERS = 64) exercises `rank_long_plain_only`.
    let long_py = "jintiantianqizhenhaowomenyiqiqugongyuanwanbawoxiangchihuoguohaoxianghe";
    assert!(long_py.len() > 64);
    for &b in long_py.as_bytes() {
        eng.key(&Key::press(b as u32, 0));
    }
    let cands = eng.candidates(6);
    assert!(!cands.is_empty());

    let locked = dumps.lock().unwrap();
    let last = locked
        .last()
        .expect("expected rank dump for >64-letter input");
    assert!(last.ranked, "expected ranked=true on >64-letter dump");
    assert_eq!(last.letters, long_py.len() as i32);
    assert!(
        !last.rime.is_empty(),
        "expected populated rime candidates in >64-letter dump"
    );
    assert!(
        last.rime.iter().any(|r| r.scored && r.plain < 0.0),
        "expected plain-scored rime entries in >64-letter dump"
    );
}

#[test]
fn pc_misread_and_two_char_alternatives_preserved() {
    for touch in [false, true] {
        let dir = TempDir::new(&format!("zh_preserve_{touch}"));
        let base = make_pinyin(&PinyinPaths {
            dict_file: zh_dict(),
            dict_offset: 0,
            dict_length: 0,
            user_dir: dir.str(),
            touch,
        });
        let s = Settings {
            page_size: if touch { 6 } else { 5 },
            fuzzy_pinyin: 0,
            ..Settings::default()
        };
        let mut zh_paths = ChineseModelPaths {
            model: zh_model(),
            next_words: touch,
            ..Default::default()
        };
        zh_paths.threads = 2;
        zh_paths.synchronous = true;
        let mut eng = with_chinese_model(base, zh_paths, None);
        eng.apply_settings(&s, true);

        // Exact 2-char alternatives must remain surfaced by `generate()` on both PC and touch.
        for (typed, expected) in [
            ("meiyou", "没油"),
            ("zhende", "真得"),
            ("gongzuo", "共作"),
            ("renshi", "人是"),
        ] {
            let cands = query_eng(&mut *eng, "", typed, 24);
            assert!(
                cands.iter().any(|c| c == expected),
                "touch={touch} missing 2-char candidate {expected} for {typed}: {cands:?}"
            );
        }

        // On PC mode, clean exact words (`tuijian` -> `推荐`, `bangong` -> `办公`) drop
        // speculative `misread` items (`体检`, `帮工`) instead of dumping them onto Page 1,
        // while genuine typos where the exact parse is obscure or missing (`jinyian`, `xianzia`)
        // still preserve full-span typo recovery.
        if !touch {
            let tuijian = query_eng(&mut *eng, "", "tuijian", 24);
            assert!(
                !tuijian.iter().any(|c| c == "体检"),
                "PC mode leaked speculative misread 体检 on clean tuijian: {tuijian:?}"
            );
            let jinyian = query_eng(&mut *eng, "", "jinyian", 24);
            assert_eq!(jinyian[0], "今天", "PC mode typo jinyian: {jinyian:?}");
            assert!(
                jinyian.iter().any(|c| c == "近一半" || c == "近一年"),
                "PC mode dropped misread correction for jinyian: {jinyian:?}"
            );
            let xianzia = query_eng(&mut *eng, "", "xianzia", 24);
            assert_eq!(xianzia[0], "现在", "PC mode typo xianzia: {xianzia:?}");
            assert!(
                xianzia.iter().any(|c| c == "闲暇"),
                "PC mode dropped misread correction for xianzia: {xianzia:?}"
            );
        }
    }
}

#[test]
fn no_multichar_after_single_char_in_expanded_chinese_model_touch_and_pc() {
    let inputs = [
        "jiangdaoli",
        "nihao",
        "zhongguo",
        "jintiantianqi",
        "woxiangchifan",
        "jiwuchuzhu",
        "jiwuchuzu",
        "nihaoma",
        "zhongguoren",
        "weijianwei",
        "cunkuanji",
        "ranqifei",
        "yazibibao",
        "chimeiwangliang",
        "puyang",
        "luguhu",
    ];
    let jiangdaoli_spam = [
        "降到里",
        "降到例",
        "降到离",
        "降到力",
        "降到理",
        "桨道理",
        "将倒立",
        "讲到里",
        "江道里",
    ];
    let rare_dict_targets = [
        ("jiwuchuzu", "吉屋出租"),
        ("yazibibao", "睚眦必报"),
        ("chimeiwangliang", "魑魅魍魉"),
        ("puyang", "濮阳"),
        ("luguhu", "泸沽湖"),
    ];

    for touch in [true, false] {
        let mut base = make_pinyin(&PinyinPaths {
            dict_file: zh_dict(),
            dict_offset: 0,
            dict_length: 0,
            user_dir: String::new(),
            touch,
        });
        assert!(base.available());
        let s = Settings {
            page_size: 6,
            fuzzy_pinyin: 0,
            emoji: Some(false),
            ..Settings::default()
        };
        base.apply_settings(&s, false);

        let mut zh_paths = ChineseModelPaths {
            model: zh_model(),
            ..Default::default()
        };
        zh_paths.threads = 2;
        zh_paths.synchronous = true;
        zh_paths.next_words = touch;
        zh_paths.field_text = touch;
        zh_paths.polling = touch;
        let mut eng = with_chinese_model(base, zh_paths, None);
        eng.apply_settings(&s, false);

        for input in inputs {
            eng.clear();
            type_str(&mut *eng, input);
            let c33 = eng.candidates(33);
            let c128 = eng.candidates(128);
            assert!(!c128.is_empty(), "touch={touch} input={input} empty");

            for (i, (a, b)) in c33.iter().zip(c128.iter()).take(32).enumerate() {
                assert_eq!(
                    a.text, b.text,
                    "touch={touch} input={input} 33 vs 128 diverged at {i}"
                );
            }

            let full_len = cp_count(&c128[0].text);
            let mut in_prefixes = false;
            let mut prev_len = full_len;
            let mut first_single: Option<usize> = None;
            for (i, c) in c128.iter().enumerate() {
                let len = cp_count(&c.text);
                if c.partial || len < full_len {
                    in_prefixes = true;
                }
                if in_prefixes {
                    assert!(
                        len <= prev_len,
                        "touch={touch} {input} len rose at {i}: {} -> {}",
                        c128[i.saturating_sub(1)].text,
                        c.text
                    );
                }
                if len == 1 {
                    first_single.get_or_insert(i);
                } else if let Some(s_idx) = first_single {
                    panic!(
                        "touch={touch} {input} multi-char '{}' at {i} after '{}' at {s_idx}",
                        c.text, c128[s_idx].text
                    );
                }
                prev_len = len;
            }

            if input == "jiangdaoli" {
                assert_eq!(c128[0].text, "讲道理", "touch={touch} jiangdaoli top-1");
                for bad in jiangdaoli_spam {
                    assert!(
                        !c128.iter().any(|c| c.text == bad),
                        "touch={touch} jiangdaoli contained tail spam '{bad}'"
                    );
                }
            }
            if input == "jiwuchuzhu" {
                for expected in ["机务处", "机务", "吉", "寄"] {
                    assert!(
                        c128.iter().any(|c| c.text == expected),
                        "touch={touch} jiwuchuzhu missing '{expected}'"
                    );
                }
            }
            if let Some(&(_, target)) = rare_dict_targets.iter().find(|&&(py, _)| py == input) {
                let pos = c128
                    .iter()
                    .position(|c| c.text == target)
                    .unwrap_or_else(|| {
                        panic!("touch={touch} input={input} missing rare dict word '{target}'")
                    });
                let single_at = first_single.unwrap_or(c128.len());
                assert!(
                    pos < single_at,
                    "touch={touch} {input} '{target}' at {pos} after 1-char at {single_at}"
                );
            }
        }
    }
}

#[test]
fn ambiguous_split_context_disambiguation_962() {
    let assert_full_before_partial = |eng: &mut dyn Engine, ctx: &str, input: &str, label: &str| {
        eng.clear();
        eng.set_context(ctx, "", false);
        type_str(eng, input);
        let cands = eng.candidates(32);
        assert!(!cands.is_empty(), "{label}: empty candidates");
        let mut saw_partial = false;
        for (i, c) in cands.iter().enumerate() {
            if c.partial {
                saw_partial = true;
            } else if saw_partial && c.text.chars().all(sebtype_pinyin::is_han) {
                panic!(
                    "{label}: full-span Han candidate '{}' at #{i} appeared after partial prefix: {:?}",
                    c.text,
                    cands.iter().map(|x| (&x.text, x.partial)).collect::<Vec<_>>()
                );
            }
        }
    };

    for touch in [true, false] {
        let tmp = TempDir::new(if touch {
            "split962_touch"
        } else {
            "split962_pc"
        });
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
            fuzzy_pinyin: 0,
            emoji: Some(false),
            ..Settings::default()
        };
        base.apply_settings(&s, true);

        let mut zh_paths = ChineseModelPaths {
            model: zh_model(),
            ..Default::default()
        };
        zh_paths.threads = 2;
        zh_paths.synchronous = true;
        zh_paths.next_words = touch;
        zh_paths.field_text = true;
        let mut eng = with_chinese_model(base, zh_paths, None);
        eng.apply_settings(&s, true);

        // 1. Unlearned `yue`: empty context prefers `月`, month contexts prefer `月`,
        //    finance contexts prefer `余额`.
        let yue_empty = query_eng(&mut *eng, "", "yue", 10);
        assert_eq!(yue_empty[0], "月", "touch={touch} empty yue: {yue_empty:?}");
        for ctx in ["几", "这个", "下个", "一", "去年的"] {
            let list = query_eng(&mut *eng, ctx, "yue", 10);
            assert_eq!(
                list[0], "月",
                "touch={touch} unlearned month ctx={ctx} yue: {list:?}"
            );
            assert_eq!(eng.preedit().text(), "yue", "touch={touch} ctx={ctx}");
        }
        for ctx in ["账户", "银行卡", "微信钱包", "查询账户"] {
            let list = query_eng(&mut *eng, ctx, "yue", 10);
            assert_eq!(
                list[0], "余额",
                "touch={touch} unlearned finance ctx={ctx} yue: {list:?}"
            );
            assert_eq!(eng.preedit().text(), "yu e", "touch={touch} ctx={ctx}");
        }
        assert_full_before_partial(&mut *eng, "账户", "yue", "unlearned finance yue");
        assert_full_before_partial(&mut *eng, "这个", "yue", "unlearned month yue");

        // 2. Learned `余额`: empty & finance contexts keep `余额` at #1, while clear month/date
        //    contexts rank `月` #1 and update preedit to `yue` instead of locking `yu e`.
        eng.learn("yu e", "余额");
        let yue_learned_empty = query_eng(&mut *eng, "", "yue", 10);
        assert_eq!(
            yue_learned_empty[0], "余额",
            "touch={touch} learned empty yue: {yue_learned_empty:?}"
        );
        for ctx in ["账户", "银行卡", "微信钱包", "查询"] {
            let list = query_eng(&mut *eng, ctx, "yue", 10);
            assert_eq!(
                list[0], "余额",
                "touch={touch} learned finance ctx={ctx} yue: {list:?}"
            );
            assert_eq!(eng.preedit().text(), "yu e", "touch={touch} ctx={ctx}");
        }
        for ctx in ["几", "这个", "下个", "一", "去年的"] {
            let list = query_eng(&mut *eng, ctx, "yue", 10);
            assert_eq!(
                list[0], "月",
                "touch={touch} learned month ctx={ctx} yue: {list:?}"
            );
            assert_eq!(eng.preedit().text(), "yue", "touch={touch} ctx={ctx}");
        }
        assert_full_before_partial(&mut *eng, "这个", "yue", "learned month yue");
        assert_full_before_partial(&mut *eng, "", "yue", "learned empty yue");

        // 3. Competing splits: `xian`/`xi'an`, `lian`/`li'an`, `jian`/`ji'an` (both unlearned and
        //    with the 2-syllable word learned).
        let xian_city = query_eng(&mut *eng, "我去", "xian", 10);
        assert_eq!(
            xian_city[0], "西安",
            "touch={touch} unlearned xian city: {xian_city:?}"
        );
        eng.learn("xi an", "西安");
        assert_eq!(
            query_eng(&mut *eng, "", "xian", 10)[0],
            "西安",
            "touch={touch} learned empty xian"
        );
        assert_eq!(
            query_eng(&mut *eng, "我去", "xian", 10)[0],
            "西安",
            "touch={touch} learned city xian"
        );
        let xian_first = query_eng(&mut *eng, "你", "xian", 10);
        assert_eq!(
            xian_first[0], "先",
            "touch={touch} learned xian 1-syl ctx: {xian_first:?}"
        );
        assert_full_before_partial(&mut *eng, "你", "xian", "learned xian 1-syl");

        let lian_case = query_eng(&mut *eng, "警方决定", "lian", 10);
        assert_eq!(
            lian_case[0], "立案",
            "touch={touch} unlearned lian case: {lian_case:?}"
        );
        eng.learn("li an", "立案");
        assert_eq!(
            query_eng(&mut *eng, "警方决定", "lian", 10)[0],
            "立案",
            "touch={touch} learned lian case"
        );
        let lian_face = query_eng(&mut *eng, "洗", "lian", 10);
        assert_eq!(
            lian_face[0], "脸",
            "touch={touch} learned lian 1-syl ctx: {lian_face:?}"
        );
        assert_full_before_partial(&mut *eng, "洗", "lian", "learned lian 1-syl");

        let jian_city = query_eng(&mut *eng, "江西", "jian", 10);
        assert_eq!(
            jian_city[0], "吉安",
            "touch={touch} unlearned jian city: {jian_city:?}"
        );
        eng.learn("ji an", "吉安");
        assert_eq!(
            query_eng(&mut *eng, "江西", "jian", 10)[0],
            "吉安",
            "touch={touch} learned jian city"
        );
        let jian_see = query_eng(&mut *eng, "再", "jian", 10);
        assert_eq!(
            jian_see[0], "见",
            "touch={touch} learned jian 1-syl ctx: {jian_see:?}"
        );
        assert_full_before_partial(&mut *eng, "再", "jian", "learned jian 1-syl");

        // 4. 9-key competing splits: unlearned & learned `983`, neutral contexts, and `94`
        //    abbreviation/synthetic non-override protection.
        if touch {
            eng.set_keys(Keys::NineKey, false);

            // Learned `余额` on `983`: empty & finance keep `余额`, date contexts pick `月`.
            assert_eq!(
                query_eng(&mut *eng, "", "983", 10)[0],
                "余额",
                "9-key learned empty 983"
            );
            assert_eq!(
                query_eng(&mut *eng, "账户", "983", 10)[0],
                "余额",
                "9-key learned finance 983"
            );
            let nk_month = query_eng(&mut *eng, "下个", "983", 10);
            assert_eq!(nk_month[0], "月", "9-key learned month 983: {nk_month:?}");
            assert_full_before_partial(&mut *eng, "下个", "983", "9-key learned month 983");

            // Learned `一` on `94` + Han context: non-exact 2-char abbreviations (`中国`/`以后`)
            // and synthetic sentences must NOT unseat learned `一`.
            eng.learn("yi", "一");
            for ctx in ["我", "今天", "北京"] {
                let list = query_eng(&mut *eng, ctx, "94", 10);
                assert_eq!(
                    list[0], "一",
                    "9-key learned 一 on 94 must not be unseated by abbr/sentence for ctx={ctx}: {list:?}"
                );
            }
            eng.set_keys(Keys::Letters, false);
        }

        // 5. Explicit apostrophe boundary (`xi'anyue` / `xi'an'yue`): must never cross `'`
        //    to emit `先余额` (`xian yu e`).
        for inp in ["xi'anyue", "xi'an'yue"] {
            let list = query_eng(&mut *eng, "账户", inp, 10);
            assert!(
                !list.iter().any(|c| c == "先余额"),
                "touch={touch} {inp} crossed explicit apostrophe to emit 先余额: {list:?}"
            );
        }

        // 6. Degenerate `X+a`/`X+o` splits (`dajia`, `nihao`) with learned words + Han context:
        //    synthetic LM generations (`打击啊`, `你哈哦`) must not bypass `guard_misread` or
        //    override learned `大家` / `你好`.
        eng.learn("da jia", "大家");
        let dajia = query_eng(&mut *eng, "我觉得", "dajia", 10);
        assert_eq!(dajia[0], "大家", "touch={touch} learned dajia: {dajia:?}");
        assert!(
            !dajia.iter().take(6).any(|c| c == "打击啊"),
            "touch={touch} degenerate synthetic 打击啊 leaked onto Page 1: {dajia:?}"
        );
        eng.learn("ni hao", "你好");
        let nihao = query_eng(&mut *eng, "我想说", "nihao", 10);
        assert_eq!(nihao[0], "你好", "touch={touch} learned nihao: {nihao:?}");
        assert!(
            !nihao.iter().take(6).any(|c| c == "你哈哦"),
            "touch={touch} degenerate synthetic 你哈哦 leaked onto Page 1: {nihao:?}"
        );

        // 7. Non-vacuous `#848`/`#760` check on `xianshi` (verified to have both full-span and partial).
        eng.clear();
        eng.set_context("这个", "", false);
        type_str(&mut *eng, "xianshi");
        let xs_cands = eng.candidates(32);
        let mut saw_full = false;
        let mut saw_partial = false;
        for (i, c) in xs_cands.iter().enumerate() {
            if c.partial {
                saw_partial = true;
            } else if c.text.chars().all(sebtype_pinyin::is_han) {
                assert!(
                    !saw_partial,
                    "touch={touch} xianshi full-span '{}' at #{i} after partial prefix",
                    c.text
                );
                saw_full = true;
            }
        }
        assert!(
            saw_full && saw_partial,
            "touch={touch} expected both full-span and partial candidates on xianshi"
        );
    }

    // 8. Unlearned neutral Han contexts (`他说`, `我看`) on QWERTY `yue`/`xian` and 9-key `983`
    //    must stay 1-char instead of flipping to 2-char splits, while unlearned 9-key `983`
    //    still picks `余额` under `账户` and `月` under `下个`.
    let mut base_u = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: true,
    });
    assert!(base_u.available());
    let s = Settings {
        page_size: 6,
        fuzzy_pinyin: 0,
        emoji: Some(false),
        ..Settings::default()
    };
    base_u.apply_settings(&s, false);
    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 2;
    zh_paths.synchronous = true;
    let mut eng_u = with_chinese_model(base_u, zh_paths, None);
    eng_u.apply_settings(&s, false);

    for ctx in ["他说", "我看"] {
        let yue_n = query_eng(&mut *eng_u, ctx, "yue", 8);
        assert_eq!(
            yue_n[0].chars().count(),
            1,
            "unlearned neutral QWERTY ctx={ctx} yue flipped to multi-char: {yue_n:?}"
        );
    }

    eng_u.set_keys(Keys::NineKey, false);
    let nk_fin = query_eng(&mut *eng_u, "账户", "983", 10);
    assert_eq!(nk_fin[0], "余额", "unlearned 9-key finance 983: {nk_fin:?}");
    let nk_date = query_eng(&mut *eng_u, "下个", "983", 10);
    assert_eq!(nk_date[0], "月", "unlearned 9-key date 983: {nk_date:?}");
    for ctx in ["他说", "我看"] {
        let nk_n = query_eng(&mut *eng_u, ctx, "983", 10);
        assert_eq!(
            nk_n[0].chars().count(),
            1,
            "unlearned neutral 9-key ctx={ctx} 983 flipped to multi-char: {nk_n:?}"
        );
    }
}

#[test]
fn simplified_mode_normalizes_traditional_context_in_worker() {
    let mut base = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: String::new(),
        touch: false,
    });
    assert!(base.available());
    assert_eq!(base.to_simplified("台灣的電腦"), "台湾的电脑");
    assert_eq!(
        base.to_simplified("今天天气真好，加油！😊"),
        "今天天气真好，加油！😊"
    );

    let s = Settings {
        page_size: 6,
        traditional: Some(false),
        ..Settings::default()
    };
    base.apply_settings(&s, true);

    let mut zh_paths = ChineseModelPaths {
        model: zh_model(),
        ..Default::default()
    };
    zh_paths.threads = 1;
    zh_paths.synchronous = true;
    let mut eng = with_chinese_model(base, zh_paths, None);
    eng.apply_settings(&s, true);

    let trad_ctx = query_eng(&mut *eng, "台灣的電腦", "henhaoyong", 10);
    let simp_ctx = query_eng(&mut *eng, "台湾的电脑", "henhaoyong", 10);
    assert_eq!(trad_ctx, simp_ctx);
}
