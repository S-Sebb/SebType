//! Real-store regression tests for Wubi 86 <-> Pinyin learned-history isolation and
//! `Core::forget_lang(Lang::Chinese)` reload of a running Wubi engine.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use sebtype_core::{keysym, modifier, Core, Key, Lang, Settings};
use sebtype_pinyin::{make_pinyin_from_dict, PinyinDict};
use sebtype_wubi::{make_wubi, WubiPaths};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sebtype-wubi-pinyin-{tag}-{}-{nanos}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn load_zh_dict() -> Arc<PinyinDict> {
    let zh_dict_path = repo_root().join("data/chinese/zh.dict");
    let mut dict = PinyinDict::new();
    assert!(
        dict.open_file(zh_dict_path.to_str().unwrap(), 0, 0),
        "failed to open {}",
        zh_dict_path.display()
    );
    Arc::new(dict)
}

fn make_core(user_dir: &Path, zh_dict: Arc<PinyinDict>) -> Core {
    let wb_dict_path = repo_root()
        .join("data/wubi/wb86.dict")
        .to_string_lossy()
        .into_owned();
    let dir = user_dir.to_string_lossy().into_owned();
    let settings = Settings {
        languages: vec![Lang::English, Lang::Chinese, Lang::Wubi],
        learning: true,
        ..Settings::default()
    };
    Core::with_default_clock(
        Box::new(move |lang| match lang {
            Lang::Chinese => Some(make_pinyin_from_dict(Arc::clone(&zh_dict), &dir, false)),
            Lang::Wubi => Some(make_wubi(WubiPaths {
                dict_file: wb_dict_path.clone(),
                user_dir: dir.clone(),
                pinyin_fallback: Some(make_pinyin_from_dict(Arc::clone(&zh_dict), &dir, false)),
                ..WubiPaths::default()
            })),
            Lang::English | Lang::Japanese => None,
        }),
        settings,
    )
}

fn type_ascii(core: &mut Core, s: &str) {
    for b in s.bytes() {
        assert!(core.key(&Key::press(b as u32, 0)));
    }
}

fn candidate_texts(core: &mut Core) -> Vec<String> {
    core.candidates(10).into_iter().map(|c| c.text).collect()
}

#[test]
fn wubi_pinyin_fallback_isolated_and_forget_pinyin_reloads_wubi() {
    let tmp = TempDir::new("isolation");
    let user_dir = tmp.path();
    let zh_wal = user_dir.join("zh_learned.wal");
    let zh_tsv = user_dir.join("zh_learned.tsv");
    let wb_wal = user_dir.join("wb86_learned.wal");

    // Shared My words entry should still be readable by Wubi's Pinyin fallback.
    let my_words = user_dir.join("zh_my_words.tsv");
    fs::write(&my_words, "星澜测试词\txinglanceshici\n").expect("write my words");

    let zh_dict = load_zh_dict();
    let mut core = make_core(user_dir, Arc::clone(&zh_dict));

    // (a) Selecting a Pinyin-fallback candidate in Wubi must NOT write to zh_learned.*,
    // while still reading shared zh_my_words.tsv.
    core.select_language(Lang::Wubi);
    type_ascii(&mut core, "xinglanceshici");
    let my_word_cands = candidate_texts(&mut core);
    assert!(
        my_word_cands.iter().any(|t| t == "星澜测试词"),
        "Wubi Pinyin fallback should read zh_my_words.tsv, got: {my_word_cands:?}"
    );
    core.clear();

    // Pick a multi-syllable Pinyin fallback phrase in Wubi ("nihao" -> "你好").
    type_ascii(&mut core, "nihao");
    let py_idx = core
        .candidates(10)
        .into_iter()
        .position(|c| c.text == "你好")
        .expect("Wubi Pinyin fallback should offer 你好 for nihao");
    core.select(py_idx as i32);
    assert_eq!(core.take_commit(), "你好");
    assert!(
        !zh_wal.exists() && !zh_tsv.exists(),
        "selecting Pinyin fallback in Wubi must not write zh_learned.wal or zh_learned.tsv"
    );

    // Also learn a Wubi-native novel word so we verify it survives forgetting Pinyin.
    core.engine(Lang::Wubi).unwrap().learn("", "星澜五笔");
    assert!(wb_wal.exists());

    // (b) Teach a novel word in Pinyin ("ziceci" -> "自测词"), then reload Wubi so its
    // Pinyin fallback loads that learned Pinyin entry.
    core.select_language(Lang::Chinese);
    let py = core.engine(Lang::Chinese).unwrap();
    py.learn("zi ce ci", "自测词");
    assert!(zh_wal.exists());

    core.select_language(Lang::Wubi);
    core.engine(Lang::Wubi).unwrap().reload();
    type_ascii(&mut core, "ziceci");
    let learned_idx = core
        .candidates(10)
        .into_iter()
        .position(|c| c.text == "自测词")
        .expect("Wubi Pinyin fallback should see Pinyin's learned word 自测词");

    // Highlight that learned Pinyin-fallback candidate in Wubi and press Ctrl+Delete.
    core.highlight_candidate(learned_idx as i32);
    assert!(core.key(&Key::press(keysym::DELETE, modifier::CTRL)));
    core.clear();

    // Pinyin's learned store must NOT be tombstoned by Ctrl+Delete in Wubi.
    core.select_language(Lang::Chinese);
    core.engine(Lang::Chinese).unwrap().reload();
    type_ascii(&mut core, "ziceci");
    let py_cands = candidate_texts(&mut core);
    assert!(
        py_cands.iter().any(|t| t == "自测词"),
        "Ctrl+Delete in Wubi must not tombstone Pinyin's learned entry; got {py_cands:?}"
    );
    core.clear();

    // (c) Calling Core::forget_lang(Lang::Chinese) while Lang::Wubi is running must
    // immediately clear forgotten Pinyin entries from Wubi's Pinyin fallback, without
    // wiping Wubi's own learned words or shared zh_my_words.tsv.
    core.select_language(Lang::Wubi);
    core.forget_lang(Lang::Chinese);

    type_ascii(&mut core, "ziceci");
    let wb_cands = candidate_texts(&mut core);
    assert!(
        !wb_cands.iter().any(|t| t == "自测词"),
        "forget_lang(Chinese) must clear 自测词 from Wubi fallback; got {wb_cands:?}"
    );
    core.clear();

    // Shared zh_my_words.tsv still resolves in Wubi after forgetting Pinyin.
    type_ascii(&mut core, "xinglanceshici");
    let my_word_after_forget = candidate_texts(&mut core);
    assert!(
        my_word_after_forget.iter().any(|t| t == "星澜测试词"),
        "zh_my_words.tsv should survive forget_lang(Chinese); got {my_word_after_forget:?}"
    );
    core.clear();

    // Wubi's own learned phrase ("星澜五笔", 4-char code "jigt") survives forgetting Pinyin,
    // either auto-committing when unique or appearing in the candidate list alongside any static
    // dictionary collision at "jigt".
    let wb_tsv = user_dir.join("wb86_learned.tsv");
    assert!(
        wb_wal.exists() || wb_tsv.exists(),
        "Wubi learned store must remain after forget_lang(Chinese)"
    );
    type_ascii(&mut core, "jigt");
    let committed = core.take_commit();
    if committed.is_empty() {
        let jigt_cands = candidate_texts(&mut core);
        assert!(
            jigt_cands.iter().any(|t| t == "星澜五笔"),
            "Wubi's own learned phrase 星澜五笔 should survive forget_lang(Chinese); got {jigt_cands:?}"
        );
        core.clear();
    } else {
        assert_eq!(
            committed, "星澜五笔",
            "Wubi's own learned phrase 星澜五笔 should survive forget_lang(Chinese)"
        );
    }
}
