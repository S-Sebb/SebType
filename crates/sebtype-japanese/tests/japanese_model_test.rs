//! Unit and integration tests for `with_japanese_model`, verified against real
//! `engines/sebtype-lm/japanese.sblm` and `data/japanese/ja.dict`. Apache-2.0, SebType.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sebtype_core::{
    modifier, Candidate, Engine, Field, Key, Lang, Preedit, RecentContext, Segment, Settings,
    TimePoint,
};
use sebtype_japanese::{
    append_utf8, is_katakana_text, make_japanese, utf8_char_count, with_japanese_model,
    JapaneseModelPaths, JapanesePaths, JapaneseRankDump,
};

use common::{
    repo_ja_dict, repo_ja_model, type_ascii, MiniJaDictBuilder, TempDir, K_BACK_SPACE, K_F7,
    K_PAGE_DOWN, K_RETURN, K_RIGHT, K_SPACE,
};

fn ja_model_path() -> String {
    let p = repo_ja_model();
    assert!(
        p.exists(),
        "engines/sebtype-lm/japanese.sblm missing at {}",
        p.display()
    );
    p.to_string_lossy().into_owned()
}

fn write_fixture_dict(dir: &Path) -> String {
    let mut d = MiniJaDictBuilder::new_model_fixture();
    d.add_entry("きく", "聞く", 4, 4, 3000);
    d.add_entry("きく", "聴く", 4, 4, 3200);
    d.add_entry("きく", "効く", 4, 4, 3300);
    d.add_entry("はし", "端", 1, 1, 3000);
    d.add_entry("はし", "橋", 1, 1, 3100);
    d.add_entry("はし", "箸", 1, 1, 3200);
    d.add_entry("わたし", "私", 1, 1, 2200);
    d.add_entry("は", "は", 2, 2, 800);
    d.add_entry("を", "を", 2, 2, 800);
    d.add_entry("が", "が", 2, 2, 800);
    d.add_entry("に", "に", 2, 2, 800);
    d.add_entry("おんがく", "音楽", 1, 1, 2400);
    d.add_entry("くすり", "薬", 1, 1, 2400);
    d.add_entry("かわ", "川", 1, 1, 2400);
    d.add_entry("にほんご", "日本語", 1, 1, 2200);
    d.add_entry("しんかんせん", "新幹線", 1, 1, 2200);
    d.add_entry("きょう", "今日", 1, 1, 2200);
    d.add_entry("てんき", "天気", 1, 1, 2400);
    let p = dir.join("mini.dict");
    fs::write(&p, d.build()).unwrap();
    p.to_string_lossy().into_owned()
}

/// Minimal fake Engine (without ModelBridge) for testing async stale-tap, learned precedence, and fallback.
#[derive(Default)]
struct FakeJaState {
    words: BTreeMap<String, Vec<Candidate>>,
    nexts: Vec<Candidate>,
    picks: Vec<String>,
    taught: Vec<String>,
    input: String,
    commit: String,
    latin: bool,
    alt: bool,
}

struct FakeJaEngine {
    state: Arc<Mutex<FakeJaState>>,
}

impl FakeJaEngine {
    fn new(state: Arc<Mutex<FakeJaState>>) -> Self {
        Self { state }
    }
}

impl Engine for FakeJaEngine {
    fn key(&mut self, k: &Key) -> bool {
        if k.release {
            return false;
        }
        let mut st = self.state.lock().unwrap();
        if k.sym == K_BACK_SPACE {
            if st.input.is_empty() {
                return false;
            }
            st.input.pop();
            return true;
        }
        if (0x20..0x7f).contains(&k.sym) {
            st.input.push(k.sym as u8 as char);
            return true;
        }
        false
    }

    fn take_commit(&mut self) -> String {
        std::mem::take(&mut self.state.lock().unwrap().commit)
    }

    fn preedit(&mut self) -> Preedit {
        let st = self.state.lock().unwrap();
        let mut p = Preedit::default();
        if !st.input.is_empty() {
            p.segments.push(Segment::new(st.input.clone(), true, false));
        }
        p
    }

    fn composing(&mut self) -> bool {
        !self.state.lock().unwrap().input.is_empty()
    }

    fn input(&mut self) -> String {
        self.state.lock().unwrap().input.clone()
    }

    fn flush(&mut self) {
        let mut st = self.state.lock().unwrap();
        let inp = std::mem::take(&mut st.input);
        st.commit.push_str(&inp);
    }

    fn clear(&mut self) {
        self.state.lock().unwrap().input.clear();
    }

    fn page_size(&mut self) -> i32 {
        6
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        let st = self.state.lock().unwrap();
        let src: &[Candidate] = if st.input.is_empty() {
            &st.nexts
        } else {
            st.words.get(&st.input).map_or(&[], Vec::as_slice)
        };
        src.iter().take(max.max(0) as usize).cloned().collect()
    }

    fn select_at(&mut self, index: i32) {
        let cands = self.candidates(40);
        if index >= 0 && (index as usize) < cands.len() {
            let text = cands[index as usize].text.clone();
            let mut st = self.state.lock().unwrap();
            st.picks.push(text.clone());
            st.commit.push_str(&text);
            st.input.clear();
        }
    }

    fn learn(&mut self, code: &str, text: &str) {
        self.state
            .lock()
            .unwrap()
            .taught
            .push(format!("{code}\t{text}"));
    }

    fn latin(&mut self) -> bool {
        self.state.lock().unwrap().latin
    }

    fn set_latin(&mut self, on: bool) {
        self.state.lock().unwrap().latin = on;
    }

    fn alternate(&mut self) -> bool {
        self.state.lock().unwrap().alt
    }

    fn set_alternate(&mut self, on: bool) {
        self.state.lock().unwrap().alt = on;
    }
}

// 1. Context-dependent homophone rescoring on PC Space conversion (preserving multi-bunsetsu segments!).
#[test]
fn pc_conversion_rescores_homophones_and_preserves_segments() {
    let td = TempDir::new("pc-homo");
    let dict_path = write_fixture_dict(&td.path);

    let jp = JapanesePaths {
        dict_file: dict_path,
        user_dir: td.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 2,
        synchronous: true,
        next_words: false,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    type_ascii(eng.as_mut(), "ongakuwokiku");
    eng.key(&Key::press(K_SPACE, 0));
    let p1 = eng.preedit();
    assert_eq!(p1.text(), "音楽を聴く");
    assert_eq!(p1.segments.len(), 2);
    assert_eq!(p1.segments[0].text, "音楽を");
    assert_eq!(p1.segments[1].text, "聴く");

    eng.key(&Key::press(K_RIGHT, 0));
    assert!(eng.preedit().segments[1].highlight);
    eng.key(&Key::press(K_F7, 0));
    assert_eq!(eng.preedit().text(), "音楽をキク");

    eng.key(&Key::press(K_RETURN, 0));
    assert_eq!(eng.take_commit(), "音楽をキク");
    eng.set_context("音楽をキク", "", false);
    assert!(eng.key(&Key::press(K_BACK_SPACE, modifier::CTRL)));
    assert!(eng.composing());
    eng.clear();
    eng.set_context("", "", false);

    type_ascii(eng.as_mut(), "kusurigakiku");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "薬が効く");

    // Verify trim() works cleanly without breaking subsequent LM rescoring.
    eng.clear();
    eng.trim();
    type_ascii(eng.as_mut(), "ongakuwokiku");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.preedit().text(), "音楽を聴く");
}

// 2. Touch mode rescoring, prefix completion (generate()), and post-commit nextWords().
#[test]
fn touch_rescoring_prefix_completion_and_next_words() {
    let td = TempDir::new("touch");
    let dict_path = write_fixture_dict(&td.path);

    let jp = JapanesePaths {
        dict_file: dict_path,
        user_dir: td.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 2,
        synchronous: true,
        next_words: true,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    eng.set_context("薬が", "", false);
    type_ascii(eng.as_mut(), "kiku");
    let cands = eng.candidates(10);
    assert!(!cands.is_empty());
    assert_eq!(cands[0].text, "効く");

    eng.clear();
    eng.set_context("東京から", "", false);
    type_ascii(eng.as_mut(), "shinkan");
    let cands = eng.candidates(10);
    assert!(!cands.is_empty());
    assert_eq!(cands[0].text, "新幹線");

    eng.clear();
    eng.set_context("今日はいい", "", false);
    let nexts = eng.candidates(10);
    assert!(!nexts.is_empty());
    assert_eq!(nexts[0].text, "天気");
    eng.select_at(0);
    assert_eq!(eng.take_commit(), "天気");
}

// 3. Learned words & My words stay ahead of unlearned LM suggestions (PC & Touch).
#[test]
fn learned_words_and_my_words_stay_ahead_of_lm() {
    let td = TempDir::new("learned");
    let dict_path = write_fixture_dict(&td.path);
    let user_dir = td.path.join("user");
    fs::create_dir_all(&user_dir).unwrap();
    fs::write(
        user_dir.join("ja_my_words.tsv"),
        "はし\tマイ箸\t名詞\tpersonal\n",
    )
    .unwrap();

    let jp = JapanesePaths {
        dict_file: dict_path,
        user_dir: user_dir.to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 2,
        synchronous: true,
        next_words: true,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
    eng.set_context("川に", "", false);
    type_ascii(eng.as_mut(), "hashi");
    let cands = eng.candidates(10);
    assert!(!cands.is_empty());
    assert_eq!(cands[0].text, "マイ箸");
    assert!(cands[0].learned);
}

// 4. Async worker & strict stale-tap validation.
#[test]
fn stale_tap_after_input_change_or_commit_is_rejected() {
    let pair = Arc::new((Mutex::new(0usize), Condvar::new()));
    let state = Arc::new(Mutex::new(FakeJaState::default()));
    {
        let mut st = state.lock().unwrap();
        st.words.insert(
            "きく".to_owned(),
            vec![
                Candidate::new("聞く"),
                Candidate::new("聴く"),
                Candidate::new("効く"),
            ],
        );
        st.words.insert(
            "はし".to_owned(),
            vec![
                Candidate::new("端"),
                Candidate::new("橋"),
                Candidate::new("箸"),
            ],
        );
    }

    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 1,
        rank_delay: Duration::from_millis(80),
        synchronous: false,
        next_words: true,
        field_text: true,
        ..Default::default()
    };
    let pair_cb = Arc::clone(&pair);
    let mut eng = with_japanese_model(
        Box::new(FakeJaEngine::new(Arc::clone(&state))) as Box<dyn Engine>,
        mp,
        Some(Arc::new(move || {
            let (lock, cv) = &*pair_cb;
            let mut count = lock.lock().unwrap();
            *count += 1;
            cv.notify_all();
        })),
    );

    eng.set_context("薬が", "", false);
    state.lock().unwrap().input = "きく".to_owned();
    eng.set_context("薬が", "", false);
    {
        let (lock, cv) = &*pair;
        let guard = lock.lock().unwrap();
        let (_g, res) = cv
            .wait_timeout_while(guard, Duration::from_secs(15), |c| *c < 1)
            .unwrap();
        assert!(!res.timed_out());
    }
    let list1 = eng.candidates(10);
    assert!(!list1.is_empty());
    assert_eq!(list1[0].text, "効く");

    state.lock().unwrap().input = "はし".to_owned();
    eng.set_context("川に", "", false);
    eng.select_at(0);
    assert!(eng.take_commit().is_empty());
    assert!(state.lock().unwrap().picks.is_empty());
    assert_eq!(state.lock().unwrap().input, "はし");

    let before_ready = *pair.0.lock().unwrap();
    {
        let (lock, cv) = &*pair;
        let guard = lock.lock().unwrap();
        let (_g, res) = cv
            .wait_timeout_while(guard, Duration::from_secs(15), |c| *c <= before_ready)
            .unwrap();
        assert!(!res.timed_out());
    }
    let list2 = eng.candidates(10);
    assert!(!list2.is_empty());
    assert_eq!(list2[0].text, "橋");

    eng.clear();
    eng.select_at(0);
    assert!(eng.take_commit().is_empty());
    assert!(state.lock().unwrap().picks.is_empty());
}

// 5. Password privacy, missing model fallback, clean shutdown, require_model.
#[test]
fn password_privacy_and_missing_model_fallback_and_clean_shutdown() {
    let td = TempDir::new("priv");
    let dict_path = write_fixture_dict(&td.path);

    // Missing model -> graceful fallback
    {
        let jp = JapanesePaths {
            dict_file: dict_path.clone(),
            user_dir: td.path.join("u1").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: td
                .path
                .join("nonexistent.sblm")
                .to_string_lossy()
                .into_owned(),
            synchronous: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        type_ascii(eng.as_mut(), "nihongo");
        let cands = eng.candidates(5);
        assert!(!cands.is_empty());
        assert_eq!(cands[0].text, "日本語");
    }

    // Password field suppresses LM context & nextWords
    {
        let jp = JapanesePaths {
            dict_file: dict_path.clone(),
            user_dir: td.path.join("u2").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 1,
            synchronous: true,
            next_words: true,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        eng.set_field(Field::Password);
        eng.set_context("今日はいい", "", false);
        assert!(eng.candidates(10).is_empty());
    }

    // Clean destruction while async job in flight
    {
        let destroyed = Arc::new(AtomicBool::new(false));
        let late_ready = Arc::new(AtomicBool::new(false));
        let d_cb = Arc::clone(&destroyed);
        let lr_cb = Arc::clone(&late_ready);
        let jp = JapanesePaths {
            dict_file: dict_path.clone(),
            user_dir: td.path.join("u3").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 1,
            rank_delay: Duration::from_millis(150),
            synchronous: false,
            ..Default::default()
        };
        {
            let mut eng = with_japanese_model(
                make_japanese(&jp),
                mp,
                Some(Arc::new(move || {
                    if d_cb.load(Ordering::Relaxed) {
                        lr_cb.store(true, Ordering::Relaxed);
                    }
                })),
            );
            eng.set_context("音楽を", "", false);
            type_ascii(eng.as_mut(), "kiku");
        }
        destroyed.store(true, Ordering::Relaxed);
        thread::sleep(Duration::from_millis(50));
        assert!(!late_ready.load(Ordering::Relaxed));
    }

    // require_model = true returns false when model fails to load
    {
        let jp = JapanesePaths {
            dict_file: dict_path,
            user_dir: td.path.join("u4").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: td
                .path
                .join("nonexistent.sblm")
                .to_string_lossy()
                .into_owned(),
            require_model: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(!eng.available());
    }
}

// 6. Stale Touch tap into Field::Password or after idle context change MUST NOT commit.
#[test]
fn stale_tap_into_password_or_idle_context_change_commits_nothing() {
    let td = TempDir::new("stale-pw");
    let dict_path = write_fixture_dict(&td.path);

    let jp = JapanesePaths {
        dict_file: dict_path,
        user_dir: td.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 2,
        synchronous: true,
        next_words: true,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    eng.set_context("お世話になっており", "", false);
    assert!(!eng.candidates(10).is_empty());

    eng.set_field(Field::Password);
    eng.select_at(0);
    assert!(eng.take_commit().is_empty());

    eng.set_field(Field::Text);
    eng.set_context("今日はいい", "", false);
    assert!(!eng.candidates(10).is_empty());
    eng.set_context("別の文脈", "", false);
    eng.select_at(0);
    assert!(eng.take_commit().is_empty());
}

// 7. Undo right after tapping an LM-only next word cleanly deletes ONLY that next word.
#[test]
fn undo_after_lm_only_next_word_leaves_previous_commit_clean() {
    let td = TempDir::new("undo-lm-next");
    let dict_path = write_fixture_dict(&td.path);

    let jp = JapanesePaths {
        dict_file: dict_path,
        user_dir: td.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 2,
        synchronous: true,
        next_words: true,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    type_ascii(eng.as_mut(), "kyou");
    let kyou_idx = eng
        .candidates(10)
        .iter()
        .position(|c| c.text == "今日")
        .unwrap() as i32;
    eng.select_at(kyou_idx);
    assert_eq!(eng.take_commit(), "今日");

    type_ascii(eng.as_mut(), "ha");
    let ha_idx = eng
        .candidates(10)
        .iter()
        .position(|c| c.text == "は")
        .unwrap() as i32;
    eng.select_at(ha_idx);
    assert_eq!(eng.take_commit(), "は");

    eng.set_context("今日はいい", "", false);
    let nexts = eng.candidates(10);
    assert!(!nexts.is_empty());
    let picked = nexts[0].text.clone();
    eng.select_at(0);
    assert_eq!(eng.take_commit(), picked);

    assert!(eng.undo());
    let ed = eng.take_edit();
    assert!(ed.delete_before > 0);
    assert!(!eng.composing());
    assert!(eng.preedit().text().is_empty());
}

// 8. Picking an LM suggestion on partial prefix or pending ASCII romaji MUST NOT pollute ja_learned.tsv.
#[test]
fn lm_suggestion_on_partial_prefix_or_pending_romaji_does_not_pollute_learned_tsv() {
    let td = TempDir::new("no-prefix-learn");
    let dict_path = write_fixture_dict(&td.path);
    let user_dir = td.path.join("user");
    fs::create_dir_all(&user_dir).unwrap();

    {
        let jp = JapanesePaths {
            dict_file: dict_path,
            user_dir: user_dir.to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: true,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), true);

        eng.set_context("新しい", "", false);
        type_ascii(eng.as_mut(), "keita");
        let cands = eng.candidates(10);
        let lm_only_idx = cands
            .iter()
            .position(|c| c.text != "けいた" && c.text != "ケイタ" && c.text != "keita")
            .unwrap() as i32;
        eng.select_at(lm_only_idx);
        assert!(!eng.take_commit().is_empty());

        eng.clear();
        eng.set_context("東京から", "", false);
        type_ascii(eng.as_mut(), "shinkans");
        let cands = eng.candidates(10);
        let shinkan_idx = cands.iter().position(|c| c.text == "新幹線").unwrap() as i32;
        eng.select_at(shinkan_idx);
        assert_eq!(eng.take_commit(), "新幹線");
        eng.save();
    }

    let learned_path = user_dir.join("ja_learned.tsv");
    if learned_path.exists() {
        let content = fs::read_to_string(&learned_path).unwrap();
        for line in content.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let reading = line.split('\t').next().unwrap_or("");
            assert_ne!(reading, "けいた", "Bogus prefix learned: {line}");
            assert_ne!(reading, "しんかん", "Bogus partial reading learned: {line}");
            assert_ne!(
                reading, "しんかんs",
                "Bogus pending-ASCII reading learned: {line}"
            );
        }
    }
}

// 9. Katakana mode with Japanese LM: reranking, beam generation, Space conversion, and mid-composition toggle.
#[test]
fn katakana_mode_touch_and_pc_respect_katakana_across_lm_rerank_and_beams() {
    let td = TempDir::new("kata-lm");
    let mut d = MiniJaDictBuilder::new_model_fixture();
    d.add_entry("きく", "聞く", 4, 4, 3000);
    d.add_entry("きく", "聴く", 4, 4, 3200);
    d.add_entry("きく", "効く", 4, 4, 3300);
    d.add_entry("おんがく", "音楽", 1, 1, 2400);
    d.add_entry("を", "を", 2, 2, 800);
    d.add_entry("しんかんせん", "新幹線", 1, 1, 2200);
    d.add_entry("こんぴゅーた", "コンピュータ", 1, 1, 3000);
    let dict_path = td.path.join("kata.dict");
    fs::write(&dict_path, d.build()).unwrap();
    let dict_str = dict_path.to_string_lossy().into_owned();

    // A. Touch mode
    {
        let jp = JapanesePaths {
            dict_file: dict_str.clone(),
            user_dir: td.path.join("u_touch").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: true,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        eng.set_alternate(true);
        eng.set_context("薬が", "", false);
        type_ascii(eng.as_mut(), "kiku");
        assert_eq!(eng.candidates(10)[0].text, "キク");

        eng.clear();
        eng.set_context("東京から", "", false);
        type_ascii(eng.as_mut(), "shinkan");
        assert_eq!(eng.candidates(10)[0].text, "シンカン");

        eng.set_alternate(false);
        assert_eq!(eng.candidates(10)[0].text, "新幹線");

        eng.set_alternate(true);
        assert_eq!(eng.candidates(10)[0].text, "シンカン");

        eng.clear();
        eng.set_context("", "", false);
        type_ascii(eng.as_mut(), "konpyu");
        let cands = eng.candidates(10);
        assert!(cands.len() >= 2);
        assert!(is_katakana_text(&cands[0].text));
        assert_eq!(cands[0].text, "コンピュータ");
    }

    // B. PC Conversion mode
    {
        let jp = JapanesePaths {
            dict_file: dict_str,
            user_dir: td.path.join("u_pc").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: false,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        eng.set_alternate(true);
        type_ascii(eng.as_mut(), "ongakuwokiku");
        eng.key(&Key::press(K_SPACE, 0));
        assert_eq!(eng.preedit().text(), "オンガクヲキク");

        eng.set_alternate(false);
        assert_eq!(eng.preedit().text(), "音楽を聴く");

        eng.set_alternate(true);
        assert_eq!(eng.preedit().text(), "オンガクヲキク");
    }
}

// 10. Async Touch mode: toggling あ -> ア mid-composition immediately exposes katakana candidates.
#[test]
fn katakana_mode_async_mid_composition_toggle_updates_immediately() {
    let td = TempDir::new("kata-async");
    let dict_path = write_fixture_dict(&td.path);

    let pair = Arc::new((Mutex::new(0usize), Condvar::new()));
    let pair_cb = Arc::clone(&pair);

    let jp = JapanesePaths {
        dict_file: dict_path,
        user_dir: td.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 1,
        rank_delay: Duration::from_millis(80),
        synchronous: false,
        next_words: true,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_japanese_model(
        make_japanese(&jp),
        mp,
        Some(Arc::new(move || {
            let (lock, cv) = &*pair_cb;
            let mut count = lock.lock().unwrap();
            *count += 1;
            cv.notify_all();
        })),
    );
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    eng.set_context("薬が", "", false);
    type_ascii(eng.as_mut(), "kiku");
    {
        let (lock, cv) = &*pair;
        let guard = lock.lock().unwrap();
        let (_g, res) = cv
            .wait_timeout_while(guard, Duration::from_secs(15), |c| *c < 1)
            .unwrap();
        assert!(!res.timed_out());
    }
    assert_eq!(eng.candidates(10)[0].text, "効く");

    let before_kata_ready = *pair.0.lock().unwrap();
    eng.set_alternate(true);
    assert_eq!(eng.candidates(10)[0].text, "キク");

    {
        let (lock, cv) = &*pair;
        let guard = lock.lock().unwrap();
        let (_g, res) = cv
            .wait_timeout_while(guard, Duration::from_secs(15), |c| *c <= before_kata_ready)
            .unwrap();
        assert!(!res.timed_out());
    }
    assert_eq!(eng.candidates(10)[0].text, "キク");

    let before_hira_ready = *pair.0.lock().unwrap();
    eng.set_alternate(false);
    {
        let (lock, cv) = &*pair;
        let guard = lock.lock().unwrap();
        let (_g, res) = cv
            .wait_timeout_while(guard, Duration::from_secs(15), |c| *c <= before_hira_ready)
            .unwrap();
        assert!(!res.timed_out());
    }
    assert_eq!(eng.candidates(10)[0].text, "効く");
}

// 11. Full dictionary + LM: "ita" in katakana mode ranks "イタ" ahead of "ヰタ".
#[test]
fn full_dict_katakana_mode_ita_ranks_exact_ahead_of_same_reading_variant() {
    let ja_dict = repo_ja_dict();
    assert!(ja_dict.exists(), "data/japanese/ja.dict missing");
    let td = TempDir::new("kata-full-lm");
    let dict_str = ja_dict.to_string_lossy().into_owned();

    // Touch + LM
    {
        let jp = JapanesePaths {
            dict_file: dict_str.clone(),
            user_dir: td.path.join("u_touch").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: true,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);
        eng.set_alternate(true);

        type_ascii(eng.as_mut(), "ita");
        let cands = eng.candidates(15);
        assert!(!cands.is_empty());
        assert_ne!(cands[0].text, "ヰタ");
        assert!(is_katakana_text(&cands[0].text));
        let ita_idx = cands
            .iter()
            .position(|c| c.text == "イタ")
            .expect("イタ missing");
        if let Some(wi_idx) = cands.iter().position(|c| c.text == "ヰタ") {
            assert!(ita_idx < wi_idx);
        }
    }

    // PC Space conversion + LM
    {
        let jp = JapanesePaths {
            dict_file: dict_str,
            user_dir: td.path.join("u_pc").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: false,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);
        eng.set_alternate(true);

        type_ascii(eng.as_mut(), "ita");
        eng.key(&Key::press(K_SPACE, 0));
        assert_eq!(eng.preedit().text(), "イタ");
    }
}

// 12. Deep context, PC idle Backspace, RecentContext, forget(), SessionCache.
#[test]
fn deep_context_backspace_recent_context_forget_and_session_cache() {
    let td = TempDir::new("pr2a-ja");
    let dict_path = write_fixture_dict(&td.path);

    // A. Deep context > 18 chars preserved & forget() clears context
    {
        let last_dump = Arc::new(Mutex::new(None::<JapaneseRankDump>));
        let dump_cb = Arc::clone(&last_dump);
        let jp = JapanesePaths {
            dict_file: dict_path.clone(),
            user_dir: td.path.join("u_deep").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: true,
            field_text: true,
            on_dump: Some(Arc::new(move |d| {
                *dump_cb.lock().unwrap() = Some(d.clone());
            })),
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), true);

        let ctx41 = "今日はとても良い天気なので友達と一緒に大きな公園へ散歩に行きました。病院でもらった薬が";
        eng.set_context(ctx41, "", false);
        type_ascii(eng.as_mut(), "kiku");
        {
            let d = last_dump.lock().unwrap().clone().expect("dump missing");
            assert!(d.ranked);
            assert!(utf8_char_count(&d.context) > 18);
            assert!(d.context.contains("今日はとても良い天気"));
        }
        assert_eq!(eng.candidates(5)[0].text, "効く");

        eng.clear();
        eng.forget();
        *last_dump.lock().unwrap() = None;
        type_ascii(eng.as_mut(), "kiku");
        let d = last_dump
            .lock()
            .unwrap()
            .clone()
            .expect("dump missing after forget");
        assert!(d.context.is_empty());
    }

    // B. PC idle Backspace pops 1 UTF-8 char; idle Return clears live line while RecentContext persists
    {
        let last_dump = Arc::new(Mutex::new(None::<JapaneseRankDump>));
        let dump_cb = Arc::clone(&last_dump);
        let jp = JapanesePaths {
            dict_file: dict_path.clone(),
            user_dir: td.path.join("u_pc_bs").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: false,
            field_text: false,
            on_dump: Some(Arc::new(move |d| {
                *dump_cb.lock().unwrap() = Some(d.clone());
            })),
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), true);

        eng.set_context("薬があ", "", false);
        assert!(!eng.key(&Key::press(K_BACK_SPACE, 0)));
        type_ascii(eng.as_mut(), "kiku");
        eng.key(&Key::press(K_SPACE, 0));
        assert_eq!(last_dump.lock().unwrap().as_ref().unwrap().context, "薬が");
        assert_eq!(eng.preedit().text(), "効く");

        eng.clear();
        let rc = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(4000))));
        rc.record_turn("app.ja", "病院でもらった薬が");
        eng.set_recent_context(Some(Arc::clone(&rc)), "app.ja");
        assert!(!eng.key(&Key::press(K_RETURN, 0)));
        *last_dump.lock().unwrap() = None;
        type_ascii(eng.as_mut(), "kiku");
        eng.key(&Key::press(K_SPACE, 0));
        assert!(last_dump
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .context
            .contains("病院でもらった薬が"));
        assert_eq!(eng.preedit().text(), "効く");
    }

    // C. Touch mode: RecentContext + SessionCache injection & scope revocation
    {
        let jp = JapanesePaths {
            dict_file: dict_path,
            user_dir: td.path.join("u_touch_rc").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: true,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), true);

        let rc = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(4000))));
        rc.record_turn("app.ja", "病院でもらった薬が");
        rc.record_commit("app.ja", "稀玖", "きく", Lang::Japanese);
        eng.set_recent_context(Some(Arc::clone(&rc)), "app.ja");

        eng.set_context("", "", false);
        assert!(eng.candidates(5).is_empty());

        // Non-empty live context receives RecentContext + live text
        {
            let turn1 = "明日は東京に出張します";
            let live = "今日は";
            let rc_next = Arc::new(RecentContext::new(Arc::new(|| TimePoint::from_secs(4000))));
            rc_next.record_turn("app.ja", turn1);
            eng.set_recent_context(None, "");
            eng.set_context(live, "", false);
            let next_no_rc: Vec<String> = eng.candidates(5).into_iter().map(|c| c.text).collect();
            eng.set_context(&format!("{turn1}\n{live}"), "", false);
            let next_comp: Vec<String> = eng.candidates(5).into_iter().map(|c| c.text).collect();
            eng.set_recent_context(Some(rc_next), "app.ja");
            eng.set_context(live, "", false);
            let next_with_rc: Vec<String> = eng.candidates(5).into_iter().map(|c| c.text).collect();
            assert_eq!(next_with_rc, next_comp);
            assert_ne!(next_with_rc, next_no_rc);

            eng.set_recent_context(None, "");
            eng.set_context("今日はいい", "", true);
            assert!(!eng.candidates(5).is_empty());
            eng.set_recent_context(Some(Arc::clone(&rc)), "app.ja");
            eng.set_context("", "", false);
        }

        type_ascii(eng.as_mut(), "kiku");
        assert!(eng.candidates(10).iter().any(|c| c.text == "稀玖"));

        eng.set_recent_context(Some(rc), "");
        assert!(!eng.candidates(10).iter().any(|c| c.text == "稀玖"));
    }
}

// 13. Device-tiered scoreCount widens from 4 -> 6 on PC only.
#[test]
fn device_tiered_score_count_widens_to_six_on_pc_only() {
    let td = TempDir::new("pr2b-ja-scorecount");
    let mut b = MiniJaDictBuilder::new_model_fixture();
    b.add_entry("かんこうちく", "観光地区", 1, 1, 2600);
    b.add_entry("かんこうちく", "感光地区", 1, 1, 2650);
    b.add_entry("かんこうちく", "刊行地区", 1, 1, 2700);
    b.add_entry("かんこうちく", "慣行地区", 1, 1, 2750);
    b.add_entry("かんこうちく", "緩行地区", 1, 1, 2800);
    b.add_entry("かんこうちく", "貫行地区", 1, 1, 2850);
    b.add_entry("かんこうちく", "敢行地区", 1, 1, 2900);
    b.add_entry("かんこう", "観光", 1, 1, 2600);
    b.add_entry("かんこう", "刊行", 1, 1, 2650);
    b.add_entry("かんこう", "慣行", 1, 1, 2700);
    b.add_entry("かんこう", "敢行", 1, 1, 2750);
    b.add_entry("かんこう", "感光", 1, 1, 2800);
    b.add_entry("かんこう", "緩行", 1, 1, 2850);
    b.add_entry("かんこう", "貫行", 1, 1, 2900);
    let dict_path = td.path.join("six.dict");
    fs::write(&dict_path, b.build()).unwrap();
    let dict_str = dict_path.to_string_lossy().into_owned();

    let run_dump = |romaji: &str,
                    touch: bool,
                    next_words: bool,
                    threads: i32,
                    override_score_count: i32,
                    ctx: &str|
     -> JapaneseRankDump {
        let dump = Arc::new(Mutex::new(None::<JapaneseRankDump>));
        let dump_cb = Arc::clone(&dump);
        let jp = JapanesePaths {
            dict_file: dict_str.clone(),
            user_dir: td
                .path
                .join(format!(
                    "u_{romaji}_{touch}_{next_words}_{threads}_{override_score_count}_{}",
                    ctx.len()
                ))
                .to_string_lossy()
                .into_owned(),
            touch,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads,
            synchronous: true,
            next_words,
            field_text: touch,
            score_count: override_score_count,
            on_dump: Some(Arc::new(move |d| {
                *dump_cb.lock().unwrap() = Some(d.clone());
            })),
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);
        if !ctx.is_empty() {
            eng.set_context(ctx, "", false);
        }
        type_ascii(eng.as_mut(), romaji);
        if !touch {
            eng.key(&Key::press(K_SPACE, 0));
        }
        let res = dump.lock().unwrap().clone().expect("dump missing");
        res
    };

    let count_scored = |d: &JapaneseRankDump| d.base.iter().filter(|c| c.scored).count();

    assert_eq!(
        run_dump("kannkouchiku", false, false, 4, 0, "").base.len(),
        6
    );
    assert_eq!(
        run_dump("kannkouchiku", false, false, 2, 0, "").base.len(),
        6
    );
    assert_eq!(
        count_scored(&run_dump("kannkouchiku", true, true, 4, 0, "")),
        4
    );
    assert_eq!(
        run_dump("kannkouchiku", false, false, 4, 3, "").base.len(),
        3
    );
    assert_eq!(
        count_scored(&run_dump("kannkou", false, false, 4, 0, "")),
        6
    );
    assert_eq!(
        count_scored(&run_dump("kannkou", false, false, 2, 0, "")),
        6
    );
    assert_eq!(
        run_dump("kannkouchiku", false, true, 2, 0, "").base.len(),
        4
    );
    assert_eq!(
        count_scored(&run_dump(
            "kannkouchiku",
            false,
            true,
            2,
            0,
            "新しい本を出版する"
        )),
        5
    );
}

// 14. Context widens rival cost window for homophones while alone stays pruned.
#[test]
fn context_widens_rival_cost_window_for_homophones_while_alone_stays_pruned() {
    let td = TempDir::new("pr826-ja-costwindow");
    let mut b = MiniJaDictBuilder::new_model_fixture();
    b.add_entry("はし", "橋", 1, 1, 2500);
    b.add_entry("はし", "箸", 1, 1, 3700);
    b.add_entry("かんこうちく", "観光地区", 1, 1, 2500);
    b.add_entry("かんこうちく", "刊行地区", 1, 1, 3700);
    let dict_path = td.path.join("homophone.dict");
    fs::write(&dict_path, b.build()).unwrap();
    let dict_str = dict_path.to_string_lossy().into_owned();

    // PC alone: pruned
    {
        let got_dump = Arc::new(AtomicBool::new(false));
        let cb = Arc::clone(&got_dump);
        let jp = JapanesePaths {
            dict_file: dict_str.clone(),
            user_dir: td.path.join("u_pc_alone").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: false,
            field_text: false,
            on_dump: Some(Arc::new(move |_| cb.store(true, Ordering::Relaxed))),
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);
        type_ascii(eng.as_mut(), "hashi");
        eng.key(&Key::press(K_SPACE, 0));
        assert!(!got_dump.load(Ordering::Relaxed));
        assert_eq!(eng.preedit().text(), "橋");
    }

    // PC with JA context: 箸 scored and promoted
    {
        let dump = Arc::new(Mutex::new(None::<JapaneseRankDump>));
        let cb = Arc::clone(&dump);
        let jp = JapanesePaths {
            dict_file: dict_str.clone(),
            user_dir: td.path.join("u_pc_ctx").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: false,
            field_text: false,
            on_dump: Some(Arc::new(move |d| *cb.lock().unwrap() = Some(d.clone()))),
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);
        eng.set_context("ラーメンを食べるときに使う", "", false);
        type_ascii(eng.as_mut(), "hashi");
        eng.key(&Key::press(K_SPACE, 0));
        let d = dump.lock().unwrap().clone().expect("dump missing");
        assert!(d.base.iter().any(|c| c.text == "箸" && c.scored));
        assert_eq!(eng.preedit().text(), "箸");
    }

    // Touch mode (kLen == 6): pruned alone, scored with JA context
    {
        let dump = Arc::new(Mutex::new(None::<JapaneseRankDump>));
        let cb = Arc::clone(&dump);
        let jp = JapanesePaths {
            dict_file: dict_str,
            user_dir: td.path.join("u_touch_ctx").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: true,
            field_text: true,
            on_dump: Some(Arc::new(move |d| *cb.lock().unwrap() = Some(d.clone()))),
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        type_ascii(eng.as_mut(), "kannkouchik");
        *dump.lock().unwrap() = None;
        type_ascii(eng.as_mut(), "u");
        assert!(dump.lock().unwrap().is_none());

        eng.clear();
        eng.set_context("新しい本を出版する", "", false);
        type_ascii(eng.as_mut(), "kannkouchik");
        *dump.lock().unwrap() = None;
        type_ascii(eng.as_mut(), "u");
        let d = dump.lock().unwrap().clone().expect("dump missing");
        assert_eq!(d.reading, "かんこうちく");
        assert!(d.base.iter().any(|c| c.text == "刊行地区" && c.scored));
    }
}

// 15. PC hybrid digit selection, paging, and async Conversion catch-up.
#[test]
fn pc_hybrid_digit_selection_paging_and_async_conversion_catch_up() {
    const K_KP1: u32 = 0xffb1;

    let td = TempDir::new("pc-831-model");
    let mut b = MiniJaDictBuilder::new_model_fixture();
    let kan_words = ["感", "観", "間", "館", "官", "管", "巻", "缶"];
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
    b.add_entry("はし", "橋", 1, 1, 2500);
    b.add_entry("はし", "箸", 1, 1, 3100);
    let dict_path = td.path.join("hybrid.dict");
    fs::write(&dict_path, b.build()).unwrap();
    let dict_str = dict_path.to_string_lossy().into_owned();

    // A. Synchronous PC wrapper
    {
        let jp = JapanesePaths {
            dict_file: dict_str.clone(),
            user_dir: td.path.join("u_sync").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: false,
            field_text: false,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        type_ascii(eng.as_mut(), "2026");
        assert!(!eng.composing());
        assert_eq!(eng.take_commit(), "2026");

        type_ascii(eng.as_mut(), "kann");
        let all_kan = eng.candidates(20);
        assert!(all_kan.len() >= 8);
        let p1 = eng.page();
        assert_eq!(p1.items.len(), 6);
        assert!(p1.labels.is_empty());
        assert_eq!(p1.cursor, 0);
        eng.key(&Key::press(K_PAGE_DOWN, 0));
        let p2 = eng.page();
        assert!(p2.items.len() >= 2);
        assert_eq!(p2.labels[0], "1. ");
        assert_eq!(p2.items[0].text, all_kan[6].text);
        eng.key(&Key::press(b'1' as u32, 0));
        assert!(!eng.composing());
        assert_eq!(eng.take_commit(), all_kan[6].text);
    }

    let wait_until_idle = |eng: &mut dyn Engine, timeout: Duration| {
        let deadline = Instant::now() + timeout;
        while eng.updating() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for background LM worker to settle"
            );
            thread::sleep(Duration::from_millis(2));
        }
    };

    // B. Async PC wrapper: pressing '1' or KP_1 catches up on in-flight LM rerank
    for pick_key in [b'1' as u32, K_KP1] {
        let jp = JapanesePaths {
            dict_file: dict_str.clone(),
            user_dir: td
                .path
                .join(format!("u_async_{pick_key}"))
                .to_string_lossy()
                .into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 1,
            rank_delay: Duration::from_millis(30),
            synchronous: false,
            require_model: true,
            next_words: false,
            field_text: false,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        // Let the async context KV-cache prime finish before starting conversion so slow
        // 2-vCPU CI runners do not burn LIST_WAIT waiting behind an unprimed context prefill.
        eng.set_context("ラーメンを食べるときに使う", "", false);
        wait_until_idle(eng.as_mut(), Duration::from_secs(15));

        type_ascii(eng.as_mut(), "hashi");
        eng.key(&Key::press(K_SPACE, 0));
        assert!(
            eng.updating(),
            "conversion LM rerank should still be in flight"
        );
        eng.key(&Key::press(pick_key, 0));
        assert!(!eng.composing());
        assert_eq!(eng.take_commit(), "箸");
    }

    // C. Mouse select() commits visible candidate without reordering underneath click
    for wait_for_worker in [false, true] {
        let ready_pair = Arc::new((Mutex::new(0usize), Condvar::new()));
        let ready_cb = Arc::clone(&ready_pair);
        let jp = JapanesePaths {
            dict_file: dict_str.clone(),
            user_dir: td
                .path
                .join(if wait_for_worker {
                    "u_click_late"
                } else {
                    "u_click_inflight"
                })
                .to_string_lossy()
                .into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 1,
            rank_delay: Duration::from_millis(100),
            synchronous: false,
            require_model: true,
            next_words: false,
            field_text: false,
            ..Default::default()
        };
        let mut eng = with_japanese_model(
            make_japanese(&jp),
            mp,
            Some(Arc::new(move || {
                let (lock, cv) = &*ready_cb;
                let mut count = lock.lock().unwrap();
                *count += 1;
                cv.notify_all();
            })),
        );
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        eng.set_context("ラーメンを食べるときに使う", "", false);
        wait_until_idle(eng.as_mut(), Duration::from_secs(15));

        type_ascii(eng.as_mut(), "hashi");
        eng.key(&Key::press(K_SPACE, 0));
        let visible = eng.page();
        assert!(!visible.is_empty());
        assert_eq!(visible.items[0].text, "橋");
        if wait_for_worker {
            let (lock, cv) = &*ready_pair;
            let guard = lock.lock().unwrap();
            let (_g, res) = cv
                .wait_timeout_while(guard, Duration::from_secs(15), |c| *c < 1)
                .unwrap();
            assert!(
                !res.timed_out(),
                "timed out waiting for late LM rerank ready callback"
            );
        }
        eng.select(0);
        assert!(!eng.composing());
        assert_eq!(eng.take_commit(), "橋");
    }

    // D. Mouse change_page() invalidates late results past LIST_WAIT
    {
        let jp = JapanesePaths {
            dict_file: dict_str,
            user_dir: td.path.join("u_page_slow").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 1,
            rank_delay: Duration::from_millis(380),
            synchronous: false,
            require_model: true,
            next_words: false,
            field_text: false,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        type_ascii(eng.as_mut(), "kann");
        eng.key(&Key::press(K_SPACE, 0));
        let p1 = eng.page();
        assert_eq!(p1.items.len(), 6);
        assert!(p1.has_next);

        eng.change_page(true);
        let p2 = eng.page();
        assert!(!p2.is_empty());
        assert!(p2.has_prev);
        assert_ne!(p2.items[0].text, p1.items[0].text);

        thread::sleep(Duration::from_millis(150));
        let p2_after = eng.page();
        assert!(p2_after.has_prev);
        assert_eq!(p2_after.items[0].text, p2.items[0].text);
    }
}

// 16. Prefix-related multi-segment conversion candidates (e.g. 羽 vs 羽根, 東京 vs 東京都) must
//     never panic in diff_has_both_kanji when one candidate's diff string is a prefix of another.
#[test]
fn pc_conversion_prefix_related_multi_segment_candidates_do_not_panic() {
    let td = TempDir::new("ja_model_prefix_diff");
    let real_dict = repo_ja_dict();
    assert!(
        real_dict.exists(),
        "data/japanese/ja.dict missing at {}",
        real_dict.display()
    );

    // A. Real ja.dict + japanese.sblm: `watashinohane` + Space (羽 vs 羽根) and `watashinotoukyouto` + Space (東京 vs 東京都)
    {
        let jp = JapanesePaths {
            dict_file: real_dict.to_string_lossy().into_owned(),
            user_dir: td.path.join("u_real").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 1,
            synchronous: true,
            require_model: true,
            next_words: false,
            field_text: false,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        for (ctx, romaji) in [
            ("白い鳥の", "watashinohane"),
            ("週末に行く", "watashinotoukyouto"),
        ] {
            eng.clear();
            eng.set_context(ctx, "", false);
            type_ascii(eng.as_mut(), romaji);
            assert!(eng.key(&Key::press(K_SPACE, 0)));
            let page = eng.page();
            assert!(
                !page.is_empty(),
                "conversion page should not be empty for {romaji}"
            );
            assert!(eng.key(&Key::press(K_RETURN, 0)));
            assert!(!eng.take_commit().is_empty());
        }
    }

    // B. Synthetic fixture forcing both directions of prefix-related multi-segment diffs:
    //    `羽` prefix of `羽根` and `東京都` with prefix `東京` within the same conversion batch.
    {
        let mut d = MiniJaDictBuilder::new_model_fixture();
        d.add_entry("わたし", "私", 1, 1, 2500);
        d.add_entry("の", "の", 2, 2, 2000);
        d.add_entry("はね", "羽", 1, 1, 3000);
        d.add_entry("はね", "羽根", 1, 1, 3050);
        d.add_entry("はね", "跳ね", 1, 1, 3100);
        d.add_entry("とうきょう", "東京都", 1, 1, 3000);
        d.add_entry("とうきょう", "東京", 1, 1, 3050);
        let dict_path = td.path.join("prefix_fixture.dict");
        fs::write(&dict_path, d.build()).unwrap();

        let jp = JapanesePaths {
            dict_file: dict_path.to_string_lossy().into_owned(),
            user_dir: td.path.join("u_synth").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 1,
            synchronous: true,
            require_model: true,
            next_words: false,
            field_text: false,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        for romaji in ["watashinohane", "watashinotoukyou"] {
            eng.clear();
            eng.set_context("今日は", "", false);
            type_ascii(eng.as_mut(), romaji);
            assert!(eng.key(&Key::press(K_SPACE, 0)));
            assert!(!eng.page().is_empty());
            assert!(eng.key(&Key::press(K_RETURN, 0)));
            assert!(!eng.take_commit().is_empty());
        }
    }
}

// 17. Touch JapaneseModel::highlighted() never matches base_idx == None when base returns -1
//     and never jumps onto a random reranked slot in zero-query next-word mode after commit.
#[test]
fn touch_highlighted_never_matches_none_or_jumps_in_zero_query_next_words() {
    let real_dict = repo_ja_dict();
    assert!(
        real_dict.exists(),
        "data/japanese/ja.dict missing at {}",
        real_dict.display()
    );
    let td = TempDir::new("ja_model_highlight");
    let jp = JapanesePaths {
        dict_file: real_dict.to_string_lossy().into_owned(),
        user_dir: td.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 2,
        synchronous: true,
        require_model: true,
        next_words: true,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), true);

    // Build a learned transition so base next-words has leading learned items (Some(_))
    // followed by LM-generated items (None) in self.shown.
    type_ascii(eng.as_mut(), "kyou");
    let kyou_idx = eng
        .candidates(10)
        .iter()
        .position(|c| c.text == "今日")
        .expect("今日 missing") as i32;
    eng.select_at(kyou_idx);
    assert_eq!(eng.take_commit(), "今日");

    type_ascii(eng.as_mut(), "tenki");
    let tenki_idx = eng
        .candidates(10)
        .iter()
        .position(|c| c.text == "天気")
        .expect("天気 missing") as i32;
    eng.select_at(tenki_idx);
    assert_eq!(eng.take_commit(), "天気");

    // Re-commit "今日" so zero-query next-word list has learned "天気" + LM-generated next words.
    eng.clear();
    eng.set_context("", "", false);
    type_ascii(eng.as_mut(), "kyou");
    let kyou_idx = eng
        .candidates(10)
        .iter()
        .position(|c| c.text == "今日")
        .expect("今日 missing") as i32;
    eng.select_at(kyou_idx);
    assert_eq!(eng.take_commit(), "今日");

    let nexts = eng.candidates(12);
    assert!(
        nexts.len() >= 2,
        "expected next-word suggestions after commit"
    );
    assert_eq!(
        eng.highlighted(),
        -1,
        "zero-query next-word highlight must remain -1 instead of jumping onto LM item (nexts={:?})",
        nexts.iter().map(|c| &c.text).collect::<Vec<_>>()
    );

    // Also verify touch Conversion highlight delegates to base selected_index cleanly.
    type_ascii(eng.as_mut(), "watashi");
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.highlighted(), 0);
    eng.key(&Key::press(K_SPACE, 0));
    assert_eq!(eng.highlighted(), 1);
}

// 18. Touch model.generate() filters reading-inconsistent continuations like だし/でした for あした.
#[test]
fn touch_generate_filters_reading_inconsistent_continuations() {
    let real_dict = repo_ja_dict();
    assert!(
        real_dict.exists(),
        "data/japanese/ja.dict missing at {}",
        real_dict.display()
    );
    let td = TempDir::new("ja_model_touch_gen_filter");
    let last_dump = Arc::new(Mutex::new(None::<JapaneseRankDump>));
    let dump_cb = Arc::clone(&last_dump);

    let jp = JapanesePaths {
        dict_file: real_dict.to_string_lossy().into_owned(),
        user_dir: td.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 2,
        synchronous: true,
        require_model: true,
        next_words: true,
        field_text: true,
        on_dump: Some(Arc::new(move |d| {
            *dump_cb.lock().unwrap() = Some(d.clone());
        })),
        ..Default::default()
    };
    let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    eng.set_context("今日はいい天気", "", false);
    type_ascii(eng.as_mut(), "ashita");
    let cands = eng.candidates(10);
    let texts: Vec<&str> = cands.iter().map(|c| c.text.as_str()).collect();
    assert!(
        !texts.contains(&"だし") && !texts.contains(&"でした"),
        "unrelated LM continuations must be filtered out for あした: {texts:?}"
    );
    assert!(
        matches!(texts.first().copied(), Some("明日" | "あした")),
        "expected 明日 or あした at rank 0 for 今日はいい天気 + ashita, got {texts:?}"
    );
    if let Some(d) = last_dump.lock().unwrap().as_ref() {
        for g in &d.generated {
            if g.text == "だし" || g.text == "でした" {
                assert!(
                    !g.accepted,
                    "dump must record reading-inconsistent generation {:?} as rejected",
                    g.text
                );
            }
        }
    }

    // Valid prefix completion with full dict still works cleanly.
    eng.clear();
    eng.set_context("新しい", "", false);
    type_ascii(eng.as_mut(), "keita");
    let keita_texts: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
    assert!(
        keita_texts.iter().any(|t| t.contains("携帯")),
        "valid prefix completion 携帯 should still be suggested: {keita_texts:?}"
    );
}

// 19. Full-sentence PC conversion widens Viterbi cost window & candidate budget when internal
//     Japanese prefix context exists (tsukuenohashi -> 机の端, kusurigakiku -> 薬が効く).
#[test]
fn pc_full_sentence_internal_japanese_prefix_widens_viterbi_window_and_budget() {
    let real_dict = repo_ja_dict();
    assert!(
        real_dict.exists(),
        "data/japanese/ja.dict missing at {}",
        real_dict.display()
    );
    let td = TempDir::new("ja_model_internal_ctx");
    let last_dump = Arc::new(Mutex::new(None::<JapaneseRankDump>));
    let dump_cb = Arc::clone(&last_dump);

    let jp = JapanesePaths {
        dict_file: real_dict.to_string_lossy().into_owned(),
        user_dir: td.path.join("user").to_string_lossy().into_owned(),
        touch: false,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 2,
        synchronous: true,
        require_model: true,
        next_words: false,
        field_text: false,
        on_dump: Some(Arc::new(move |d| {
            *dump_cb.lock().unwrap() = Some(d.clone());
        })),
        ..Default::default()
    };
    let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    for (romaji, expected) in [("tsukuenohashi", "机の端"), ("kusurigakiku", "薬が効く")] {
        eng.clear();
        eng.set_context("", "", false);
        *last_dump.lock().unwrap() = None;
        type_ascii(eng.as_mut(), romaji);
        eng.key(&Key::press(K_SPACE, 0));
        let dump = last_dump
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| panic!("expected LM conversion rank dump for {romaji}"));
        assert!(
            dump.base.iter().any(|c| c.text == expected && c.scored),
            "expected {expected:?} to be within widened cost window & scored for {romaji}; base={:?}",
            dump.base
        );
        assert_eq!(
            eng.preedit().text(),
            expected,
            "unexpected conversion result for {romaji}; base={:?}",
            dump.base
        );
    }
}

// 20. Non-text fields (Plain/Phone/Number/Password) never leak touch next-word candidates/picks
//     and never leak desktop raw keystrokes into JapaneseModel context/lm_context.
#[test]
fn non_text_fields_guard_touch_context_picks_and_desktop_context_leak() {
    let td = TempDir::new("ja_model_non_text_fields");
    let dict_path = write_fixture_dict(&td.path);

    // (a) Touch mode: set_context with a learned bigram prefix in Plain/Phone/Number/Password
    //     does NOT populate next-word candidates or let select_at(0) commit anything.
    {
        let jp = JapanesePaths {
            dict_file: dict_path.clone(),
            user_dir: td.path.join("u_touch").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: true,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), true);

        // Learn transition "今日" -> "天気".
        type_ascii(eng.as_mut(), "kyou");
        let idx = eng
            .candidates(10)
            .iter()
            .position(|c| c.text == "今日")
            .unwrap() as i32;
        eng.select_at(idx);
        assert_eq!(eng.take_commit(), "今日");
        type_ascii(eng.as_mut(), "tenki");
        let idx = eng
            .candidates(10)
            .iter()
            .position(|c| c.text == "天気")
            .unwrap() as i32;
        eng.select_at(idx);
        assert_eq!(eng.take_commit(), "天気");

        // Sanity check: in Field::Text, setting context "今日" surfaces next-word candidates.
        eng.set_context("今日", "", false);
        assert!(!eng.candidates(10).is_empty());

        for field in [Field::Plain, Field::Phone, Field::Number, Field::Password] {
            eng.set_field(field);
            eng.set_context("今日", "", false);
            assert!(
                eng.candidates(10).is_empty(),
                "non-text field {field:?} must not populate touch next-word candidates"
            );
            eng.select_at(0);
            assert!(
                eng.take_commit().is_empty(),
                "non-text field {field:?} must not allow pick() to commit"
            );
        }
    }

    // (b) Desktop JapaneseModel (field_text: false): typing a phone number in Field::Phone or
    //     email in Field::Plain must NOT leak into context/lm_context after returning to Field::Text.
    {
        let last_dump = Arc::new(Mutex::new(None::<JapaneseRankDump>));
        let dump_cb = Arc::clone(&last_dump);
        let jp = JapanesePaths {
            dict_file: dict_path,
            user_dir: td.path.join("u_pc").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: false,
            field_text: false,
            on_dump: Some(Arc::new(move |d| {
                *dump_cb.lock().unwrap() = Some(d.clone());
            })),
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), true);

        for (field, secret_sample) in [
            (Field::Phone, "090-1234-5678"),
            (Field::Plain, "alice@example.com"),
            (Field::Number, "314159"),
            (Field::Password, "hunter2"),
        ] {
            eng.set_field(Field::Text);
            eng.set_context("今日はいい", "", false);
            eng.set_field(field);
            for b in secret_sample.bytes() {
                assert!(!eng.key(&Key::press(b as u32, 0)));
            }
            eng.set_field(Field::Text);
            *last_dump.lock().unwrap() = None;
            type_ascii(eng.as_mut(), "kiku");
            eng.key(&Key::press(K_SPACE, 0));
            let dump = last_dump.lock().unwrap().clone().expect("dump missing");
            assert!(
                dump.context.is_empty(),
                "context leaked after {field:?}: {:?}",
                dump.context
            );
            eng.clear();
        }
    }
}

// 21. Touch mode does not widen the Viterbi cost window for standalone single-segment words
//     merely because they share a 2-character Japanese prefix.
#[test]
fn touch_single_segment_shared_prefix_stays_pruned_without_context() {
    let td = TempDir::new("ja_model_touch_single_seg_prune");
    let mut b = MiniJaDictBuilder::new_model_fixture();
    b.add_entry("かんこうちく", "観光地区", 1, 1, 2500);
    b.add_entry("かんこうちく", "観光地帯", 1, 1, 3700);
    let dict_path = td.path.join("shared_pref.dict");
    fs::write(&dict_path, b.build()).unwrap();

    let dump = Arc::new(Mutex::new(None::<JapaneseRankDump>));
    let cb = Arc::clone(&dump);
    let jp = JapanesePaths {
        dict_file: dict_path.to_string_lossy().into_owned(),
        user_dir: td.path.join("user").to_string_lossy().into_owned(),
        touch: true,
        ..Default::default()
    };
    let mp = JapaneseModelPaths {
        model: ja_model_path(),
        threads: 2,
        synchronous: true,
        next_words: true,
        field_text: true,
        on_dump: Some(Arc::new(move |d| {
            *cb.lock().unwrap() = Some(d.clone());
        })),
        ..Default::default()
    };
    let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
    assert!(eng.available());
    eng.apply_settings(&Settings::default(), false);

    type_ascii(eng.as_mut(), "kannkouchik");
    *dump.lock().unwrap() = None;
    type_ascii(eng.as_mut(), "u");
    assert!(
        dump.lock().unwrap().is_none(),
        "standalone single-segment touch words sharing '観光' must remain pruned without context"
    );
}

// 22. Right-hand (`after`) cursor context disambiguates homophones in PC conversion and touch
//     prediction (e.g. `|で食べる` -> `箸`, `|を渡る` -> `橋`), while selection & non-text fields
//     clear `after`.
#[test]
fn right_hand_after_context_disambiguates_hashi_and_respects_privacy() {
    let dict = repo_ja_dict();
    assert!(dict.exists(), "data/japanese/ja.dict missing");
    let td = TempDir::new("ja_model_after_ctx");

    // PC conversion with real ja.dict + japanese.sblm
    {
        let jp = JapanesePaths {
            dict_file: dict.to_string_lossy().into_owned(),
            user_dir: td.path.join("pc").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: false,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        // `ctx |で食べる|0` + `hashi` + `Space` -> `箸` outranks `橋`.
        eng.set_context("", "で食べる", false);
        type_ascii(eng.as_mut(), "hashi");
        eng.key(&Key::press(K_SPACE, 0));
        let cands_eat: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
        let pos_chopsticks_eat = cands_eat.iter().position(|t| t == "箸");
        let pos_bridge_eat = cands_eat.iter().position(|t| t == "橋");
        assert!(
            matches!((pos_chopsticks_eat, pos_bridge_eat), (Some(a), Some(b)) if a < b),
            "expected 箸 before 橋 for '|で食べる', got {cands_eat:?}"
        );
        eng.clear();

        // `ctx |を渡る|0` + `hashi` + `Space` -> `橋` outranks `箸`.
        eng.set_context("", "を渡る", false);
        type_ascii(eng.as_mut(), "hashi");
        eng.key(&Key::press(K_SPACE, 0));
        let cands_cross: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
        let pos_bridge_cross = cands_cross.iter().position(|t| t == "橋");
        let pos_chopsticks_cross = cands_cross.iter().position(|t| t == "箸");
        assert!(
            matches!((pos_bridge_cross, pos_chopsticks_cross), (Some(a), Some(b)) if a < b),
            "expected 橋 before 箸 for '|を渡る', got {cands_cross:?}"
        );
        eng.clear();

        // Selection active -> `after` is ignored and behaves like standalone empty-after.
        eng.set_context("", "で食べる", true);
        type_ascii(eng.as_mut(), "hashi");
        eng.key(&Key::press(K_SPACE, 0));
        let cands_sel: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
        eng.clear();

        eng.set_context("", "", false);
        type_ascii(eng.as_mut(), "hashi");
        eng.key(&Key::press(K_SPACE, 0));
        let cands_plain: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
        assert_eq!(cands_sel[0], cands_plain[0]);
        eng.clear();

        // Non-text field clears `after` and never leaks it back into Field::Text.
        eng.set_context("", "で食べる", false);
        eng.set_field(Field::Password);
        eng.set_field(Field::Text);
        type_ascii(eng.as_mut(), "hashi");
        eng.key(&Key::press(K_SPACE, 0));
        let cands_after_pw: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
        assert_eq!(cands_after_pw[0], cands_plain[0]);
        eng.clear();
    }

    // Touch mode with real ja.dict + japanese.sblm
    {
        let jp = JapanesePaths {
            dict_file: dict.to_string_lossy().into_owned(),
            user_dir: td.path.join("touch").to_string_lossy().into_owned(),
            touch: true,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: true,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        eng.set_context("", "で食べる", false);
        type_ascii(eng.as_mut(), "hashi");
        let t_eat: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
        let pos_chop_eat = t_eat.iter().position(|t| t == "箸");
        let pos_br_eat = t_eat.iter().position(|t| t == "橋");
        assert!(
            matches!((pos_chop_eat, pos_br_eat), (Some(a), Some(b)) if a < b),
            "touch: expected 箸 before 橋 for '|で食べる', got {t_eat:?}"
        );
        eng.clear();

        eng.set_context("", "を渡る", false);
        type_ascii(eng.as_mut(), "hashi");
        let t_cross: Vec<String> = eng.candidates(10).into_iter().map(|c| c.text).collect();
        let pos_br_cross = t_cross.iter().position(|t| t == "橋");
        let pos_chop_cross = t_cross.iter().position(|t| t == "箸");
        assert!(
            matches!((pos_br_cross, pos_chop_cross), (Some(a), Some(b)) if a < b),
            "touch: expected 橋 before 箸 for '|を渡る', got {t_cross:?}"
        );
    }

    // Multi-segment diff-span conversion with both common prefix (`私は`) and common suffix
    // (`で` + `ご飯`) plus right-hand `after` context (`を食べる`): continuation scoring must use
    // `score_ctx + score_span` (`私は箸で` + `ご飯を食べる`) without duplicating prefix or suffix.
    {
        let mut b = MiniJaDictBuilder::new_model_fixture();
        b.add_entry("わたし", "私", 1, 1, 2200);
        b.add_entry("は", "は", 2, 2, 800);
        b.add_entry("はし", "橋", 1, 1, 2800);
        b.add_entry("はし", "箸", 1, 1, 3200);
        b.add_entry("で", "で", 2, 2, 800);
        b.add_entry("を", "を", 2, 2, 800);
        b.add_entry("ごはん", "ご飯", 1, 1, 2400);
        b.add_entry("みち", "道", 1, 1, 2400);
        let diff_dict_path = td.path.join("diff_after.dict");
        fs::write(&diff_dict_path, b.build()).unwrap();

        let jp = JapanesePaths {
            dict_file: diff_dict_path.to_string_lossy().into_owned(),
            user_dir: td.path.join("diff_pc").to_string_lossy().into_owned(),
            touch: false,
            ..Default::default()
        };
        let mp = JapaneseModelPaths {
            model: ja_model_path(),
            threads: 2,
            synchronous: true,
            next_words: false,
            field_text: true,
            ..Default::default()
        };
        let mut eng = with_japanese_model(make_japanese(&jp), mp, None);
        assert!(eng.available());
        eng.apply_settings(&Settings::default(), false);

        eng.set_context("", "を食べる", false);
        type_ascii(eng.as_mut(), "watashihahashidegohan");
        eng.key(&Key::press(K_SPACE, 0));
        let p = eng.preedit();
        assert_eq!(
            p.segments.len(),
            3,
            "expected 3 bunsetsu segments, got {:?}",
            p.segments
        );
        assert_eq!(
            p.text(),
            "私は箸でご飯",
            "expected diff-span after-context to pick 私は箸でご飯, got {:?}",
            p.text()
        );
        eng.clear();

        eng.set_context("", "をわたる", false);
        type_ascii(eng.as_mut(), "watashihahashiwomichi");
        eng.key(&Key::press(K_SPACE, 0));
        let p2 = eng.preedit();
        assert_eq!(
            p2.text(),
            "私は橋を道",
            "expected diff-span after-context to keep 私は橋を道, got {:?}",
            p2.text()
        );
    }
}
