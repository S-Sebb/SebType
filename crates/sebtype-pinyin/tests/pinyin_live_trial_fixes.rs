//! Regression tests for Pinyin editing, Ctrl+Delete under LM, Traditional toggle,
//! numeric/phone fields, cursor mapping, BackSpace, Home/End, 9-key Return, `[`/`]`,
//! and punctuation quote/digit-separator reconciliation.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sebtype_core::{keysym, modifier, Candidate, Engine, Field, Key, Keys, Preedit, Settings};
use sebtype_pinyin::{make_pinyin, with_chinese_model, ChineseModelPaths, PinyinPaths};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sebtype-pinyin-lt-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn str(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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

fn make_real_pinyin(user_dir: &str, touch: bool) -> Box<dyn Engine> {
    let mut eng = make_pinyin(&PinyinPaths {
        dict_file: zh_dict(),
        dict_offset: 0,
        dict_length: 0,
        user_dir: user_dir.to_owned(),
        touch,
    });
    assert!(eng.available());
    eng
}

fn make_real_chinese(user_dir: &str, touch: bool, field_text: bool) -> Box<dyn Engine> {
    let base = make_real_pinyin(user_dir, touch);
    let paths = ChineseModelPaths {
        model: zh_model(),
        threads: 1,
        synchronous: true,
        field_text,
        ..Default::default()
    };
    let mut eng = with_chinese_model(base, paths, None);
    eng.set_field(Field::Text);
    eng
}

fn type_str(eng: &mut dyn Engine, s: &str) {
    for b in s.bytes() {
        let _ = eng.key(&Key::press(b as u32, 0));
    }
}

#[derive(Default)]
struct FakeState {
    input: String,
    cands: Vec<(String, String, bool)>, // (text, preedit, learned)
    highlighted: i32,
    deleted: Vec<(i32, String)>,
    bracketed: Vec<(char, i32, String)>,
    context: String,
    commit: String,
    traditional: bool,
    keys: Keys,
    preedit_map: BTreeMap<String, String>,
}

struct FakeEngine(Arc<Mutex<FakeState>>);

impl Engine for FakeEngine {
    fn key(&mut self, k: &Key) -> bool {
        if k.release {
            return false;
        }
        let mut s = self.0.lock().unwrap();
        if (k.mods & modifier::CTRL) != 0 && k.sym == keysym::DELETE && !s.input.is_empty() {
            let h = s.highlighted;
            let text = s
                .cands
                .get(h as usize)
                .map(|c| c.0.clone())
                .unwrap_or_default();
            s.deleted.push((h, text));
            return true;
        }
        if (k.sym == b'[' as u32 || k.sym == b']' as u32) && !s.input.is_empty() {
            let h = s.highlighted;
            let text = s
                .cands
                .get(h as usize)
                .map(|c| c.0.clone())
                .unwrap_or_default();
            s.bracketed.push((k.sym as u8 as char, h, text));
            return true;
        }
        if k.sym == keysym::LEFT && !s.input.is_empty() {
            return true;
        }
        if k.sym == keysym::RIGHT && !s.input.is_empty() {
            return true;
        }
        if (b'a' as u32..=b'z' as u32).contains(&k.sym)
            || (s.keys == Keys::NineKey && (b'2' as u32..=b'9' as u32).contains(&k.sym))
            || k.sym == b'\'' as u32
        {
            s.input.push(k.sym as u8 as char);
            s.highlighted = 0;
            return true;
        }
        if k.sym == keysym::BACK_SPACE && !s.input.is_empty() {
            s.input.pop();
            s.highlighted = 0;
            return true;
        }
        if (k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER) && !s.input.is_empty() {
            let fallback = s.cands.first().map(|c| c.1.clone()).unwrap_or_default();
            s.commit.push_str(&fallback);
            s.input.clear();
            return true;
        }
        false
    }

    fn take_commit(&mut self) -> String {
        std::mem::take(&mut self.0.lock().unwrap().commit)
    }

    fn preedit(&mut self) -> Preedit {
        self.preedit_for(0)
    }

    fn preedit_for(&mut self, index: i32) -> Preedit {
        let s = self.0.lock().unwrap();
        if s.input.is_empty() {
            return Preedit::default();
        }
        let text = s
            .cands
            .get(index as usize)
            .map(|c| c.1.clone())
            .or_else(|| s.preedit_map.get(&s.input).cloned())
            .unwrap_or_else(|| s.input.clone());
        Preedit {
            segments: vec![sebtype_core::Segment::new(text, true, true)],
            cursor: 0,
        }
    }

    fn composing(&mut self) -> bool {
        !self.0.lock().unwrap().input.is_empty()
    }

    fn input(&mut self) -> String {
        self.0.lock().unwrap().input.clone()
    }

    fn active_input(&mut self) -> String {
        self.0.lock().unwrap().input.clone()
    }

    fn clear(&mut self) {
        let mut s = self.0.lock().unwrap();
        s.input.clear();
        s.highlighted = 0;
    }

    fn flush(&mut self) {
        self.clear();
    }

    fn latin(&mut self) -> bool {
        false
    }

    fn set_latin(&mut self, _on: bool) {}

    fn page_size(&mut self) -> i32 {
        6
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        let s = self.0.lock().unwrap();
        if s.input.is_empty() {
            return Vec::new();
        }
        s.cands
            .iter()
            .take(max.max(0) as usize)
            .map(|(text, _, learned)| Candidate {
                text: text.clone(),
                comment: String::new(),
                learned: *learned,
                sentence: false,
                partial: false,
            })
            .collect()
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        let s = self.0.lock().unwrap();
        if s.input.is_empty() || index < 0 {
            return None;
        }
        s.cands
            .get(index as usize)
            .map(|(text, _, learned)| Candidate {
                text: text.clone(),
                comment: String::new(),
                learned: *learned,
                sentence: false,
                partial: false,
            })
    }

    fn highlighted(&mut self) -> i32 {
        let s = self.0.lock().unwrap();
        if s.input.is_empty() {
            -1
        } else {
            s.highlighted
        }
    }

    fn highlight_at(&mut self, index: i32) {
        let mut s = self.0.lock().unwrap();
        if index >= 0 && (index as usize) < s.cands.len() {
            s.highlighted = index;
        }
    }

    fn select_at(&mut self, index: i32) {
        let mut s = self.0.lock().unwrap();
        if let Some((text, _, _)) = s.cands.get(index as usize).cloned() {
            s.commit.push_str(&text);
            s.input.clear();
            s.highlighted = 0;
        }
    }

    fn alternate(&mut self) -> bool {
        self.0.lock().unwrap().traditional
    }

    fn set_alternate(&mut self, on: bool) {
        self.0.lock().unwrap().traditional = on;
    }

    fn set_keys(&mut self, keys: Keys, _landscape: bool) {
        self.0.lock().unwrap().keys = keys;
    }

    fn set_context(&mut self, before: &str, _after: &str, _selection: bool) {
        self.0.lock().unwrap().context = before.to_owned();
    }

    fn char_readings(&self, cp: char) -> Vec<String> {
        match cp {
            '你' => vec!["ni".into()],
            '好' => vec!["hao".into()],
            '拟' => vec!["ni".into()],
            '号' => vec!["hao".into()],
            '月' => vec!["yue".into()],
            '余' => vec!["yu".into()],
            '额' => vec!["e".into()],
            _ => Vec::new(),
        }
    }

    fn available(&mut self) -> bool {
        true
    }
}

#[test]
fn ctrl_delete_under_lm_deletes_highlighted_rime_candidate_and_keeps_left_right_consistent() {
    let state = Arc::new(Mutex::new(FakeState {
        cands: vec![
            ("拟号".into(), "ni hao".into(), false),
            ("你好".into(), "ni hao".into(), true),
        ],
        ..Default::default()
    }));
    let paths = ChineseModelPaths {
        model: zh_model(),
        threads: 1,
        synchronous: true,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_chinese_model(Box::new(FakeEngine(Arc::clone(&state))), paths, None);
    eng.set_field(Field::Text);
    eng.set_context("请说", "", false);

    type_str(&mut *eng, "nihao");
    let list = eng.candidates(6);
    assert!(list.len() >= 2, "expected >=2 candidates: {list:?}");

    // LM promotes "你好" (rime idx 1) above "拟号" (rime idx 0).
    assert_eq!(
        list[0].text, "你好",
        "expected LM to promote 你好: {list:?}"
    );
    assert_eq!(
        list[1].text, "拟号",
        "expected LM to rerank 拟号 to slot 1: {list:?}"
    );

    // Slot 0 under LM maps to rime idx 1 ("你好"), not raw idx 0.
    assert!(eng.key(&Key::press(keysym::DELETE, modifier::CTRL)));
    assert_eq!(
        std::mem::take(&mut state.lock().unwrap().deleted),
        vec![(1, "你好".to_owned())]
    );

    // Highlight slot 1 via Down and press Ctrl+Delete -> deletes rime idx 0 ("拟号").
    let _ = eng.candidates(6);
    assert!(eng.key(&Key::press(keysym::DOWN, 0)));
    assert_eq!(eng.highlighted(), 1);
    assert!(eng.key(&Key::press(keysym::DELETE, modifier::CTRL)));
    assert_eq!(
        std::mem::take(&mut state.lock().unwrap().deleted),
        vec![(0, "拟号".to_owned())]
    );

    // Base highlight is reset and matches wrapper after Down + Left.
    let _ = eng.candidates(6);
    assert!(eng.key(&Key::press(keysym::DOWN, 0)));
    assert_eq!(eng.highlighted(), 1);
    assert!(eng.key(&Key::press(keysym::LEFT, 0)));
    assert_eq!(eng.highlighted(), 0);

    // Bracket selection `[` also forwards the highlighted candidate under LM.
    let list2 = eng.candidates(6);
    let shown_second_2 = list2[1].text.clone();
    assert!(eng.key(&Key::press(keysym::DOWN, 0)));
    assert!(eng.key(&Key::press(b'[' as u32, 0)));
    let bracketed = std::mem::take(&mut state.lock().unwrap().bracketed);
    assert_eq!(bracketed, vec![('[', 0, shown_second_2)]);
}

#[test]
fn model_only_ctrl_delete_and_bracket_noop_reset_base_highlight() {
    let state = Arc::new(Mutex::new(FakeState {
        cands: vec![("拟号".into(), "ni hao".into(), false)],
        ..Default::default()
    }));
    let paths = ChineseModelPaths {
        model: zh_model(),
        threads: 1,
        synchronous: true,
        field_text: true,
        ..Default::default()
    };
    let mut eng = with_chinese_model(Box::new(FakeEngine(Arc::clone(&state))), paths, None);
    eng.set_field(Field::Text);
    eng.set_context("请说", "", false);

    // Base only has "拟号", so any other candidate returned under LM is model-only (rime == None).
    type_str(&mut *eng, "nihao");
    let list = eng.candidates(6);
    let model_only_idx =
        list.iter()
            .position(|c| c.text != "拟号")
            .unwrap_or_else(|| panic!("expected model-only candidate in {list:?}")) as i32;

    // Add a second rime candidate after list() so base highlight_at(1) can stay non-zero.
    state
        .lock()
        .unwrap()
        .cands
        .push(("他".into(), "ta".into(), true));

    // Model-only Ctrl+Delete is a no-op on deletion AND resets base highlight to 0.
    state.lock().unwrap().highlighted = 1;
    eng.highlight_at(model_only_idx);
    assert!(eng.key(&Key::press(keysym::DELETE, modifier::CTRL)));
    assert_eq!(state.lock().unwrap().highlighted, 0);
    assert!(state.lock().unwrap().deleted.is_empty());

    // Model-only `[` is a no-op on bracket handling AND resets base highlight to 0.
    state.lock().unwrap().highlighted = 1;
    eng.highlight_at(model_only_idx);
    assert!(eng.key(&Key::press(b'[' as u32, 0)));
    assert_eq!(state.lock().unwrap().highlighted, 0);
    assert!(state.lock().unwrap().bracketed.is_empty());
}

#[test]
fn nine_key_return_with_empty_active_preedit_falls_through_without_discarding() {
    struct EmptyPreeditFake(Arc<Mutex<FakeState>>);
    impl Engine for EmptyPreeditFake {
        fn key(&mut self, k: &Key) -> bool {
            if k.sym == keysym::RETURN {
                // Base engine chooses whether to keep or commit; here verify wrapper fell through.
                let mut s = self.0.lock().unwrap();
                s.commit.push_str("FALLTHROUGH");
                return true;
            }
            FakeEngine(Arc::clone(&self.0)).key(k)
        }
        fn take_commit(&mut self) -> String {
            FakeEngine(Arc::clone(&self.0)).take_commit()
        }
        fn preedit(&mut self) -> Preedit {
            let s = self.0.lock().unwrap();
            if s.input.is_empty() {
                Preedit::default()
            } else {
                Preedit {
                    segments: vec![sebtype_core::Segment::new(String::new(), true, true)],
                    cursor: 0,
                }
            }
        }
        fn preedit_for(&mut self, _index: i32) -> Preedit {
            self.preedit()
        }
        fn composing(&mut self) -> bool {
            FakeEngine(Arc::clone(&self.0)).composing()
        }
        fn input(&mut self) -> String {
            FakeEngine(Arc::clone(&self.0)).input()
        }
        fn active_input(&mut self) -> String {
            FakeEngine(Arc::clone(&self.0)).active_input()
        }
        fn clear(&mut self) {
            FakeEngine(Arc::clone(&self.0)).clear()
        }
        fn flush(&mut self) {
            FakeEngine(Arc::clone(&self.0)).flush()
        }
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _on: bool) {}
        fn page_size(&mut self) -> i32 {
            6
        }
        fn candidates(&mut self, max: i32) -> Vec<Candidate> {
            FakeEngine(Arc::clone(&self.0)).candidates(max)
        }
        fn highlighted(&mut self) -> i32 {
            FakeEngine(Arc::clone(&self.0)).highlighted()
        }
        fn highlight_at(&mut self, index: i32) {
            FakeEngine(Arc::clone(&self.0)).highlight_at(index)
        }
        fn select_at(&mut self, index: i32) {
            FakeEngine(Arc::clone(&self.0)).select_at(index)
        }
        fn alternate(&mut self) -> bool {
            FakeEngine(Arc::clone(&self.0)).alternate()
        }
        fn set_alternate(&mut self, on: bool) {
            FakeEngine(Arc::clone(&self.0)).set_alternate(on)
        }
        fn set_keys(&mut self, keys: Keys, landscape: bool) {
            FakeEngine(Arc::clone(&self.0)).set_keys(keys, landscape)
        }
        fn set_context(&mut self, before: &str, after: &str, selection: bool) {
            FakeEngine(Arc::clone(&self.0)).set_context(before, after, selection)
        }
        fn available(&mut self) -> bool {
            true
        }
    }

    let state = Arc::new(Mutex::new(FakeState {
        keys: Keys::NineKey,
        cands: vec![("你好".into(), String::new(), false)],
        ..Default::default()
    }));
    let paths = ChineseModelPaths {
        model: zh_model(),
        threads: 1,
        synchronous: true,
        field_text: true,
        ..Default::default()
    };
    let mut zh = with_chinese_model(Box::new(EmptyPreeditFake(Arc::clone(&state))), paths, None);
    zh.set_field(Field::Text);
    zh.set_keys(Keys::NineKey, false);

    type_str(&mut *zh, "64426");
    assert!(zh.composing());
    assert!(zh.key(&Key::press(keysym::RETURN, 0)));
    assert!(
        zh.composing(),
        "empty active preedit must fall through to base instead of calling clear()"
    );
    assert_eq!(zh.take_commit(), "FALLTHROUGH");
}

#[test]
fn traditional_toggle_invalidates_shown_before_ui_refresh() {
    let tmp = TempDir::new("trad-toggle");
    let mut eng = make_real_chinese(&tmp.str(), false, true);

    type_str(&mut *eng, "ruanjian");
    let simp = eng.candidates(6);
    assert_eq!(simp[0].text, "软件");

    // Toggle Traditional via apply_settings WITHOUT refreshing candidates() first.
    let s = Settings {
        traditional: Some(true),
        ..Settings::default()
    };
    eng.apply_settings(&s, true);
    eng.select_at(0);
    assert_eq!(eng.take_commit(), "軟件");

    // Now test set_alternate(false) WITHOUT refreshing candidates() first.
    type_str(&mut *eng, "ruanjian");
    let trad = eng.candidates(6);
    assert_eq!(trad[0].text, "軟件");
    eng.set_alternate(false);
    eng.select_at(0);
    assert_eq!(eng.take_commit(), "软件");
}

#[test]
fn number_and_phone_fields_behave_as_plain_fields() {
    let tmp = TempDir::new("num-phone");
    let mut eng = make_real_pinyin(&tmp.str(), false);

    for field in [Field::Number, Field::Phone] {
        eng.set_field(Field::Text);
        type_str(&mut *eng, "nihao");
        assert!(eng.composing());

        eng.set_field(field);
        assert!(!eng.composing(), "{field:?} should clear prior composition");
        assert!(
            !eng.key(&Key::press(b'n' as u32, 0)),
            "{field:?} should pass letters through"
        );
        assert!(!eng.composing());
        assert!(eng.candidates(5).is_empty());
    }
}

#[test]
fn qwerty_cursor_mapping_over_apostrophe_and_home_end() {
    let tmp = TempDir::new("cursor-apos");
    let mut eng = make_real_pinyin(&tmp.str(), false);

    type_str(&mut *eng, "xi'an");
    let pre_end = eng.preedit();
    assert_eq!(pre_end.cursor, 0);
    let shown = pre_end.text();
    assert!(
        shown.contains(' ') || shown.contains('\''),
        "expected separator in preedit {shown:?}"
    );

    let mut positions = vec![shown.len()];
    for _ in 0..5 {
        assert!(eng.key(&Key::press(keysym::LEFT, 0)));
        positions.push(eng.preedit().cursor as usize);
    }
    // Every Left press must strictly move the displayed cursor left (no dead presses).
    for w in positions.windows(2) {
        assert!(
            w[1] < w[0],
            "expected strictly decreasing cursor positions in {positions:?} for preedit {shown:?}"
        );
    }
    assert_eq!(*positions.last().unwrap(), 0);

    // Home jumps to active_start(), End jumps to end (cursor == 0).
    assert!(eng.key(&Key::press(keysym::END, 0)));
    assert_eq!(eng.preedit().cursor, 0);
    assert!(eng.key(&Key::press(keysym::HOME, 0)));
    assert_eq!(eng.preedit().cursor, 0_i32); // cursor is 0 at index 0 when no locked prefix

    // Inserting 'e' right after End -> Left -> Left (at `xi'|an`) inserts between `'` and `a`.
    assert!(eng.key(&Key::press(keysym::END, 0)));
    assert!(eng.key(&Key::press(keysym::LEFT, 0))); // xi'a|n
    assert!(eng.key(&Key::press(keysym::LEFT, 0))); // xi'|an
    assert!(eng.key(&Key::press(b'e' as u32, 0)));
    assert_eq!(eng.input(), "xi'ean");

    // Home after partial selection stays after the locked prefix, never before it.
    eng.clear();
    type_str(&mut *eng, "nihaoma");
    let cands = eng.candidates(20);
    let ni_idx = cands.iter().position(|c| c.text == "你").unwrap() as i32;
    eng.select_at(ni_idx);
    let locked_bytes = "你".len() as i32;
    assert!(eng.key(&Key::press(keysym::HOME, 0)));
    assert_eq!(eng.preedit().cursor, locked_bytes);
    assert!(eng.key(&Key::press(keysym::END, 0)));
    assert_eq!(eng.preedit().cursor, 0);
}

#[test]
fn backspace_after_partial_selection_and_inside_locked_nine_key_syllable() {
    let tmp = TempDir::new("bs-locked");
    let mut eng = make_real_pinyin(&tmp.str(), false);

    // QWERTY partial selection:
    // 1) Immediate BackSpace right after a partial pick undoes the partial pick.
    type_str(&mut *eng, "nihaoma");
    let cands = eng.candidates(20);
    let nihao_idx = cands.iter().position(|c| c.text == "你好").unwrap() as i32;
    eng.select_at(nihao_idx);
    assert_eq!(eng.active_input(), "ma");
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(eng.active_input(), "nihaoma");

    // 2) After moving the cursor or typing more letters, BackSpace deletes at cursor_pos
    //    instead of unlocking the partial selection.
    let cands2 = eng.candidates(20);
    let nihao_idx2 = cands2.iter().position(|c| c.text == "你好").unwrap() as i32;
    eng.select_at(nihao_idx2);
    assert!(eng.key(&Key::press(keysym::LEFT, 0))); // m|a
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(eng.active_input(), "a");
    assert_eq!(eng.preedit().segments[0].text, "你好");

    // At active_start(): BackSpace unlocks "你好".
    assert!(eng.key(&Key::press(keysym::HOME, 0)));
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(eng.active_input(), "nihaoa");

    // Typing after partial pick then BackSpace deletes the typed char without unlocking.
    eng.clear();
    type_str(&mut *eng, "nihaoma");
    let cands3 = eng.candidates(20);
    let nihao_idx3 = cands3.iter().position(|c| c.text == "你好").unwrap() as i32;
    eng.select_at(nihao_idx3);
    assert!(eng.key(&Key::press(b'n' as u32, 0)));
    assert_eq!(eng.active_input(), "man");
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(eng.active_input(), "ma");
    assert_eq!(eng.preedit().segments[0].text, "你好");

    // Candidate navigation (including no-op UP at highlight 0) ends the immediate-undo window.
    eng.clear();
    type_str(&mut *eng, "nihaoma");
    let cands4 = eng.candidates(20);
    let nihao_idx4 = cands4.iter().position(|c| c.text == "你好").unwrap() as i32;
    eng.select_at(nihao_idx4);
    assert_eq!(eng.highlighted(), 0);
    assert!(eng.key(&Key::press(keysym::UP, 0))); // no-op at highlight 0
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(eng.active_input(), "m");
    assert_eq!(eng.preedit().segments[0].text, "你好");

    eng.clear();
    type_str(&mut *eng, "nihaoma");
    let cands5 = eng.candidates(20);
    let nihao_idx5 = cands5.iter().position(|c| c.text == "你好").unwrap() as i32;
    eng.select_at(nihao_idx5);
    assert!(eng.key(&Key::press(keysym::DOWN, 0)));
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(eng.active_input(), "m");
    assert_eq!(eng.preedit().segments[0].text, "你好");

    // 9-key locked syllable: BackSpace inside locked syllable deletes digit instead of only popping.
    eng.clear();
    eng.set_keys(Keys::NineKey, false);
    type_str(&mut *eng, "64426");
    let sb = eng.syllable_prefixes();
    let ni_sb = sb.iter().position(|s| s == "ni").unwrap() as i32;
    assert!(eng.select_syllable_prefix(ni_sb));

    // At end: BackSpace deletes trailing '6'.
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(eng.input(), "6442");
    assert!(eng.key(&Key::press(b'6' as u32, 0)));
    assert_eq!(eng.input(), "64426");

    // Move cursor to index 1 (inside locked "ni"): BackSpace deletes '6' at index 0.
    assert!(eng.key(&Key::press(keysym::HOME, 0)));
    assert!(eng.key(&Key::press(keysym::RIGHT, 0)));
    assert!(eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert_eq!(eng.input(), "4426");
}

#[test]
fn nine_key_return_strips_trailing_separator_and_commits_displayed_lm_preedit() {
    let tmp = TempDir::new("nk-ret");
    let mut eng = make_real_pinyin(&tmp.str(), true);
    eng.set_keys(Keys::NineKey, false);

    type_str(&mut *eng, "64426'");
    assert!(eng.key(&Key::press(keysym::RETURN, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "nihao");

    type_str(&mut *eng, "64'426'");
    assert!(eng.key(&Key::press(keysym::RETURN, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "ni'hao");

    // Under LM reranking, 9-key Return commits the displayed reranked preedit, not cands[0].
    let state = Arc::new(Mutex::new(FakeState {
        keys: Keys::NineKey,
        cands: vec![
            ("月".into(), "yue".into(), false),
            ("余额".into(), "yu e".into(), false),
        ],
        ..Default::default()
    }));
    let paths = ChineseModelPaths {
        model: zh_model(),
        threads: 1,
        synchronous: true,
        field_text: true,
        ..Default::default()
    };
    let mut zh = with_chinese_model(Box::new(FakeEngine(Arc::clone(&state))), paths, None);
    zh.set_field(Field::Text);
    zh.set_keys(Keys::NineKey, false);
    zh.set_context("账户", "", false);

    type_str(&mut *zh, "983");
    let cands = zh.candidates(6);
    assert_eq!(
        cands[0].text, "余额",
        "expected LM to rerank 余额 first under 账户: {cands:?}"
    );
    let displayed = zh.preedit().text();
    assert_eq!(displayed, "yu e");

    assert!(zh.key(&Key::press(keysym::RETURN, 0)));
    assert!(!zh.composing());
    assert_eq!(zh.take_commit(), "yue");

    // Also verify when LM picks a genuinely different spelling preedit than cands[0].
    {
        let mut s = state.lock().unwrap();
        s.cands = vec![
            ("拟号".into(), "ni hao".into(), false),
            ("你好".into(), "yi hao".into(), false),
        ];
    }
    zh.set_context("请说", "", false);
    type_str(&mut *zh, "94426'");
    let cands2 = zh.candidates(6);
    assert_eq!(cands2[0].text, "你好");
    assert_eq!(zh.preedit().text(), "yi hao");
    assert!(zh.key(&Key::press(keysym::RETURN, 0)));
    assert_eq!(zh.take_commit(), "yihao");
}

#[test]
fn bracket_select_char_guarded_for_long_sentence_and_partial_candidate() {
    let tmp = TempDir::new("brackets");
    let mut eng = make_real_pinyin(&tmp.str(), false);

    // Normal 2-char word still works.
    type_str(&mut *eng, "zhongguo");
    assert!(eng.key(&Key::press(b'[' as u32, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "中");

    type_str(&mut *eng, "zhongguo");
    assert!(eng.key(&Key::press(b']' as u32, 0)));
    assert!(!eng.composing());
    assert_eq!(eng.take_commit(), "国");

    // Long sentence (> 4 chars) is guarded so composition is not silently discarded.
    type_str(&mut *eng, "buyaofangxiangcaixiexie");
    let first = eng.candidates(1)[0].clone();
    assert!(
        first.sentence && first.text.chars().count() > 4,
        "expected long sentence candidate, got {first:?}"
    );
    assert!(eng.key(&Key::press(b'[' as u32, 0)));
    assert!(eng.composing());
    assert_eq!(eng.take_commit(), "");
    eng.clear();

    // Partial candidate is guarded so remaining input is not silently discarded.
    type_str(&mut *eng, "nihaoma");
    let cands = eng.candidates(20);
    let partial_idx = cands
        .iter()
        .position(|c| c.partial && c.text == "你好")
        .expect("expected partial 你好 candidate") as i32;
    eng.highlight_at(partial_idx);
    assert!(eng.key(&Key::press(b'[' as u32, 0)));
    assert!(eng.composing());
    assert_eq!(eng.take_commit(), "");
}

#[test]
fn punctuation_smart_quotes_and_digit_separator_reconciliation() {
    let tmp = TempDir::new("punct");
    let mut eng = make_real_pinyin(&tmp.str(), false);

    // `"` + BackSpace + `"` -> opening quote again.
    assert!(eng.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(eng.take_commit(), "“");
    assert!(!eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert!(eng.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(eng.take_commit(), "“");

    // `"` + Return + `"` -> opening quote again.
    assert!(!eng.key(&Key::press(keysym::RETURN, 0)));
    assert!(eng.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(eng.take_commit(), "“");

    // `'` + BackSpace + `'` -> opening single quote again.
    eng.set_context("", "", false);
    assert!(eng.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(eng.take_commit(), "‘");
    assert!(!eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert!(eng.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(eng.take_commit(), "‘");

    // Context quote reconciliation.
    eng.set_context("他说“好", "", false);
    assert!(!eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert!(eng.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(eng.take_commit(), "”");

    eng.set_context("他说“", "", false);
    assert!(!eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert!(eng.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(eng.take_commit(), "“");

    eng.set_context("他说“你好”", "", false);
    assert!(eng.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(eng.take_commit(), "“");

    // Popping a closing quote when its opening quote was trimmed re-arms the closing quote.
    eng.set_context("好”", "", false);
    assert!(!eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert!(eng.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(eng.take_commit(), "”");

    eng.set_context("好’", "", false);
    assert!(!eng.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert!(eng.key(&Key::press(b'\'' as u32, 0)));
    assert_eq!(eng.take_commit(), "’");

    // Digit-ending context enables decimal separator `.` -> `.`.
    eng.set_context("价格是3", "", false);
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), ".");

    // Jumping to a new digit-ending context overwrites AfterSep('.').
    assert!(!eng.key(&Key::press(b'1' as u32, 0)));
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), ".");
    eng.set_context("总价是4", "", false);
    assert!(eng.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(eng.take_commit(), ".");

    // Full Chinese wrapper with field_text = true.
    let mut zh = make_real_chinese(&tmp.str(), false, true);
    zh.set_context("价格是3", "", false);
    assert!(zh.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(zh.take_commit(), ".");
    // Second `.` immediately after must still turn into `。` (sync_base_context must not clobber AfterSep).
    assert!(zh.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(zh.take_commit(), "。");

    // Stale AfterDigit does not leak across non-digit context jump in Chinese wrapper.
    assert!(!zh.key(&Key::press(b'1' as u32, 0)));
    zh.set_context("你好", "", false);
    assert!(zh.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(zh.take_commit(), "。");

    // Stale digit context in sync_base_context must not re-arm AfterDigit after typing Latin.
    zh.set_context("3", "", false);
    assert!(!zh.key(&Key::press(b'A' as u32, 0)));
    assert!(zh.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(zh.take_commit(), "。");

    // A genuine new host digit context (e.g. "3A" -> "3") still arms AfterDigit.
    zh.set_context("3A", "", false);
    zh.set_context("3", "", false);
    assert!(zh.key(&Key::press(b'.' as u32, 0)));
    assert_eq!(zh.take_commit(), ".");

    // Quote pairing & BackSpace reconciliation under Chinese wrapper with field_text = true.
    zh.set_context("你好", "", false);
    assert!(zh.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(zh.take_commit(), "“");
    assert!(zh.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(zh.take_commit(), "”");

    zh.set_context("你好“", "", false);
    assert!(!zh.key(&Key::press(keysym::BACK_SPACE, 0)));
    zh.set_context("你好", "", false);
    assert!(zh.key(&Key::press(b'"' as u32, 0)));
    assert_eq!(zh.take_commit(), "“");
}
