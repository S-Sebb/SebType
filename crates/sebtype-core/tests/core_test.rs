// SebType core unit tests: ported 1:1 from core/test/core_test.cpp (sebtype-logic suite). Apache-2.0, SebType.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sebtype_core::keycap;
use sebtype_core::{
    char_sym, fuzzy, keysym, modifier, pack_expanded_grid, system_language_with, types_text,
    Candidate, Chore, Core, Edit, Engine, ExpandedGridLayout, ExpandedGridMetrics,
    ExpandedGridState, ExpandedKeyKind, ExpandedRow, Field, Key, Lang, MenuItem, MenuItemKind,
    Preedit, RecentContext, Segment, Settings, TimePoint, EXPANDED_FETCH_COUNT, EXPANDED_MAX_COLS,
};

const SHIFT_L: u32 = keysym::SHIFT_L;
const SHIFT_R: u32 = keysym::SHIFT_R;
const CONTROL_L: u32 = keysym::CONTROL_L;
const ALT_L: u32 = keysym::ALT_L;
const SUPER_L: u32 = keysym::SUPER_L;

#[derive(Default)]
struct FakeState {
    typed: String,
    commit: String,
    latin_on: bool,
    alt: bool,
    deploying: bool,
    loaded: bool,
    total: i32,
    cursor: i32,
    seen: Vec<u32>,
    field: Field,
    learning: bool,
}

impl FakeState {
    fn new() -> Self {
        Self {
            loaded: true,
            total: 20,
            learning: true,
            ..Default::default()
        }
    }
}

struct FakeEngine {
    state: Arc<Mutex<FakeState>>,
}

impl FakeEngine {
    fn new(state: Arc<Mutex<FakeState>>) -> Self {
        Self { state }
    }
}

impl Engine for FakeEngine {
    fn key(&mut self, k: &Key) -> bool {
        let mut s = self.state.lock().unwrap();
        s.seen.push(k.sym);
        if k.release || s.latin_on || s.deploying || !s.loaded {
            return false;
        }
        if (b'a' as u32..=b'z' as u32).contains(&k.sym)
            && (k.mods & (modifier::CTRL | modifier::ALT)) == 0
        {
            s.typed.push(k.sym as u8 as char);
            s.cursor = 0;
            return true;
        }
        if k.sym == b' ' as u32 && !s.typed.is_empty() {
            let cursor = s.cursor;
            drop(s);
            self.select_at(cursor);
            return true;
        }
        false
    }

    fn take_commit(&mut self) -> String {
        std::mem::take(&mut self.state.lock().unwrap().commit)
    }

    fn preedit(&mut self) -> Preedit {
        let s = self.state.lock().unwrap();
        if s.typed.is_empty() {
            Preedit::default()
        } else {
            Preedit {
                segments: vec![Segment::new(s.typed.clone(), false, false)],
                cursor: 0,
            }
        }
    }

    fn composing(&mut self) -> bool {
        !self.state.lock().unwrap().typed.is_empty()
    }

    fn flush(&mut self) {
        let mut s = self.state.lock().unwrap();
        let typed = std::mem::take(&mut s.typed);
        s.commit.push_str(&typed);
        s.commit.push('0');
    }

    fn clear(&mut self) {
        self.state.lock().unwrap().typed.clear();
    }

    fn page_size(&mut self) -> i32 {
        6
    }

    fn candidate_at(&mut self, i: i32) -> Option<Candidate> {
        let s = self.state.lock().unwrap();
        if s.typed.is_empty() || i < 0 || i >= s.total {
            return None;
        }
        Some(Candidate::new(format!("{}{}", s.typed, i)))
    }

    fn highlighted(&mut self) -> i32 {
        let s = self.state.lock().unwrap();
        if s.typed.is_empty() {
            -1
        } else {
            s.cursor
        }
    }

    fn select_at(&mut self, i: i32) {
        if let Some(c) = self.candidate_at(i) {
            let mut s = self.state.lock().unwrap();
            s.commit.push_str(&c.text);
            s.typed.clear();
        }
    }

    fn highlight_at(&mut self, i: i32) {
        self.state.lock().unwrap().cursor = i;
    }

    fn latin(&mut self) -> bool {
        self.state.lock().unwrap().latin_on
    }

    fn set_latin(&mut self, on: bool) {
        let mut s = self.state.lock().unwrap();
        if on {
            let typed = std::mem::take(&mut s.typed);
            s.commit.push_str(&typed);
        }
        s.latin_on = on;
    }

    fn alternate(&mut self) -> bool {
        self.state.lock().unwrap().alt
    }

    fn set_alternate(&mut self, on: bool) {
        self.state.lock().unwrap().alt = on;
    }

    fn set_field(&mut self, f: Field) {
        self.state.lock().unwrap().field = f;
    }

    fn busy(&mut self) -> bool {
        self.state.lock().unwrap().deploying
    }

    fn available(&mut self) -> bool {
        self.state.lock().unwrap().loaded
    }

    fn apply_settings(&mut self, _settings: &Settings, learn: bool) {
        self.state.lock().unwrap().learning = learn;
    }
}

struct CoreHarness {
    now: Arc<Mutex<TimePoint>>,
    engines: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<FakeState>>>>>,
    core: Core,
}

impl CoreHarness {
    fn new() -> Self {
        let now = Arc::new(Mutex::new(TimePoint::ZERO));
        let engines: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<FakeState>>>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let engines_clone = Arc::clone(&engines);
        let now_clone = Arc::clone(&now);
        let core = Core::new(
            Box::new(move |l| {
                if l == Lang::English {
                    return None;
                }
                let st = Arc::new(Mutex::new(FakeState::new()));
                engines_clone.lock().unwrap().insert(l, Arc::clone(&st));
                Some(Box::new(FakeEngine::new(st)))
            }),
            Settings::default(),
            Arc::new(move || *now_clone.lock().unwrap()),
        );
        Self { now, engines, core }
    }

    fn advance(&self, d: Duration) {
        *self.now.lock().unwrap() += d;
    }

    fn engine_state(&self, lang: Lang) -> Arc<Mutex<FakeState>> {
        Arc::clone(
            self.engines
                .lock()
                .unwrap()
                .get(&lang)
                .expect("engine not started"),
        )
    }

    fn press(&mut self, sym: u32, mods: u32) -> bool {
        self.core.key(&Key::press(sym, mods))
    }

    fn release(&mut self, sym: u32, mods: u32) -> bool {
        self.core.key(&Key::release(sym, mods))
    }

    fn tap(&mut self, sym: u32, mods: u32) -> bool {
        let taken = self.press(sym, mods);
        self.release(sym, mods);
        taken
    }

    fn type_str(&mut self, s: &str) {
        for b in s.bytes() {
            self.tap(b as u32, 0);
        }
    }

    fn shift_tap(&mut self, sym: u32) {
        self.press(sym, 0);
        self.advance(Duration::from_millis(100));
        self.release(sym, modifier::SHIFT);
    }

    fn win_space(&mut self, taps: usize) {
        self.press(SUPER_L, 0);
        for _ in 0..taps {
            self.tap(b' ' as u32, modifier::SUPER);
        }
        self.release(SUPER_L, modifier::SUPER);
    }

    fn chord(&mut self, mods: u32, sym: u32) {
        if (mods & modifier::CTRL) != 0 {
            self.press(CONTROL_L, 0);
        }
        if (mods & modifier::SHIFT) != 0 {
            self.press(SHIFT_L, mods & modifier::CTRL);
        }
        if (mods & modifier::ALT) != 0 {
            self.press(ALT_L, 0);
        }
        self.tap(sym, mods);
        if (mods & modifier::ALT) != 0 {
            self.release(ALT_L, mods);
        }
        if (mods & modifier::SHIFT) != 0 {
            self.release(SHIFT_L, mods);
        }
        if (mods & modifier::CTRL) != 0 {
            self.release(CONTROL_L, mods & modifier::CTRL);
        }
    }

    fn menu_labels(&mut self) -> Vec<String> {
        self.core
            .menu()
            .into_iter()
            .map(|item| {
                if item.kind == MenuItemKind::Separator {
                    "-".to_owned()
                } else {
                    item.label
                }
            })
            .collect()
    }
}

#[test]
fn win_space_toggles_home_and_last_other_language() {
    let mut h = CoreHarness::new();
    assert_eq!(h.core.language(), Lang::English);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Chinese);
    assert_eq!(h.core.take_notice(false), "中文 (拼音)");
    assert_eq!(h.core.take_notice(false), "");
    h.shift_tap(SHIFT_L);
    assert_eq!(h.core.take_notice(true), "abc");
    h.shift_tap(SHIFT_L);
    assert_eq!(h.core.take_notice(false), "中文 (拼音)");
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::English);
    assert_eq!(h.core.take_notice(true), "en");
    h.win_space(2);
    assert_eq!(h.core.language(), Lang::English);
    h.core.select_language(Lang::Japanese);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::English);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Japanese);
    h.core.select_language(Lang::English);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Japanese);
}

#[test]
fn each_app_keeps_its_language_and_a_new_one_starts_home() {
    let mut h = CoreHarness::new();
    h.core.focus_app("browser", false);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Chinese);
    h.core.take_notice(false);
    h.type_str("ni");
    h.core.focus_app("game", false);
    assert_eq!(h.core.language(), Lang::English);
    assert_eq!(h.core.take_notice(false), "");
    assert_eq!(h.core.take_commit(), "");
    assert!(h
        .engine_state(Lang::Chinese)
        .lock()
        .unwrap()
        .typed
        .is_empty());
    assert!(!h.press(b'w' as u32, 0));
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Chinese);
    h.core.select_language(Lang::Japanese);
    h.core.focus_app("browser", false);
    assert_eq!(h.core.language(), Lang::Chinese);
    h.win_space(1);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Chinese);
    h.core.focus_app("game", false);
    assert_eq!(h.core.language(), Lang::Japanese);
    h.core.focus_app("editor", false);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Chinese);
    h.core.focus_app("notes", false);
    h.core.focus_app("browser", false);
    h.win_space(1);
    h.core.select_language(Lang::Japanese);
    h.core.focus_app("notes", false);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Japanese);

    h.core.focus_app("browser", false);
    h.shift_tap(SHIFT_L);
    assert!(h.core.latin());
    h.core.focus_app("chat", false);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Japanese);
    assert!(!h.core.latin());

    h.core
        .set_settings(Settings::parse("[Languages]\nOrder=en,zh\n"));
    h.core.focus_app("game", false);
    assert_eq!(h.core.language(), Lang::English);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Chinese);
    h.core.forget_app("browser");
    h.core.focus_app("browser", false);
    assert_eq!(h.core.language(), Lang::English);
}

#[test]
fn focus_app_preserve_shift_and_rebind_app() {
    let mut h = CoreHarness::new();
    h.core.focus_app("t3code", false);
    h.core.select_language(Lang::Chinese);
    h.core.take_notice(true);

    h.core.focus_app("qq", false);
    h.core.select_language(Lang::Chinese);
    h.core.take_notice(true);

    h.core.focus_app("qq", false);
    h.press(SHIFT_L, 0);
    h.core.focus_app("t3code", true);
    h.advance(Duration::from_millis(50));
    h.release(SHIFT_L, modifier::SHIFT);
    assert_eq!(h.core.language(), Lang::Chinese);
    assert!(h.core.latin());
    assert_eq!(h.core.take_notice(true), "abc");

    h.core.focus_app("qq", false);
    assert_eq!(h.core.language(), Lang::Chinese);
    h.core.focus_app("qq", false);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::English);
    h.core.rebind_app("t3code");
    assert_eq!(h.core.language(), Lang::English);

    h.core.focus_app("qq", false);
    assert_eq!(h.core.language(), Lang::Chinese);
    h.core.focus_app("t3code", false);
    assert_eq!(h.core.language(), Lang::English);
}

#[test]
fn types_text_keys_but_not_modifiers_shortcuts_or_releases() {
    assert!(types_text(&Key::press(b'a' as u32, 0)));
    assert!(types_text(&Key::press(b'A' as u32, modifier::SHIFT)));
    assert!(types_text(&Key::press(b'1' as u32, 0)));
    assert!(!types_text(&Key::release(b'a' as u32, 0)));
    assert!(!types_text(&Key::press(b' ' as u32, modifier::SUPER)));
    assert!(!types_text(&Key::release(SUPER_L, modifier::SUPER)));
    assert!(!types_text(&Key::press(SHIFT_L, 0)));
    assert!(!types_text(&Key::press(b'c' as u32, modifier::CTRL)));
}

#[test]
fn switching_commits_what_is_typed_and_first_language_is_home() {
    let mut h = CoreHarness::new();
    h.core
        .set_settings(Settings::parse("[Languages]\nOrder=zh,en\n"));
    assert_eq!(h.core.language(), Lang::English);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Chinese);
    h.type_str("ni");
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::English);
    assert_eq!(h.core.take_commit(), "ni");
    assert_eq!(h.menu_labels(), vec!["中文 (拼音)", "English", "-"]);
    h.core
        .set_settings(Settings::parse("[Languages]\nOrder=ja\n"));
    assert_eq!(h.core.language(), Lang::Japanese);
    assert_eq!(
        Settings::parse("[Languages]\nOrder=ja,en,zh\n").serialize(),
        "[Languages]\nOrder=ja,en,zh\n"
    );

    let mut phone = Settings::parse("[Languages]\nOrder=en,zh\n");
    phone.commit_on_switch = false;
    h.core.set_settings(phone);
    h.core.select_language(Lang::Chinese);
    h.type_str("ni");
    h.core.select_language(Lang::English);
    assert_eq!(h.core.take_commit(), "");
    assert!(h
        .engine_state(Lang::Chinese)
        .lock()
        .unwrap()
        .typed
        .is_empty());
    assert!(!h.engines.lock().unwrap().contains_key(&Lang::Japanese));
}

#[test]
fn focus_moving_away_types_in_what_is_typed_and_clear_drops_it() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);
    h.type_str("ni");
    assert_eq!(h.core.unfinished(), "ni");
    h.core.focus_out();
    assert_eq!(h.core.take_commit(), "ni");
    assert!(h
        .engine_state(Lang::Chinese)
        .lock()
        .unwrap()
        .typed
        .is_empty());
    h.core.focus_out();
    assert_eq!(h.core.take_commit(), "");
    h.type_str("hao");
    h.core.clear();
    assert_eq!(h.core.take_commit(), "");
    assert!(h
        .engine_state(Lang::Chinese)
        .lock()
        .unwrap()
        .typed
        .is_empty());
}

#[test]
fn shift_tap_toggles_english_letters_only_when_alone() {
    let mut h = CoreHarness::new();
    h.shift_tap(SHIFT_L);
    assert_eq!(h.core.language(), Lang::English);
    h.core.select_language(Lang::Chinese);
    h.type_str("ni");
    h.shift_tap(SHIFT_L);
    assert!(h.core.latin());
    assert_eq!(h.core.take_commit(), "ni");
    assert_eq!(h.core.icon(), "zh-a");
    h.shift_tap(SHIFT_L);
    assert!(!h.core.latin());
    assert_eq!(h.core.icon(), "zh");

    h.press(SHIFT_L, 0);
    h.tap(b'K' as u32, modifier::SHIFT);
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(!h.core.latin());

    h.press(CONTROL_L, 0);
    h.press(SHIFT_L, modifier::CTRL);
    h.release(SHIFT_L, modifier::CTRL | modifier::SHIFT);
    h.release(CONTROL_L, modifier::CTRL);
    assert!(!h.core.latin());

    h.press(SHIFT_L, 0);
    h.advance(Duration::from_millis(600));
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(!h.core.latin());

    for &s in &h.engine_state(Lang::Chinese).lock().unwrap().seen {
        assert_ne!(s, SHIFT_L);
    }
}

#[test]
fn switching_back_ends_shift_taps_english() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Japanese);
    h.core.set_alternate(true);
    h.shift_tap(SHIFT_L);
    h.win_space(1);
    h.win_space(1);
    assert_eq!(h.core.language(), Lang::Japanese);
    assert!(!h.core.latin());
    assert_eq!(h.core.icon(), "kata");
    h.core.select_language(Lang::Chinese);
    h.shift_tap(SHIFT_L);
    h.core.select_language(Lang::English);
    h.core.select_language(Lang::Chinese);
    assert_eq!(h.core.icon(), "zh");
}

#[test]
fn caps_lock_shows_capital_a() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Japanese);
    h.shift_tap(SHIFT_L);
    assert_eq!(h.core.icon(), "ja-a");
    h.tap(keysym::CAPS_LOCK, 0);
    assert_eq!(h.core.icon(), "ja-caps");
    h.tap(b'a' as u32, modifier::LOCK);
    assert_eq!(h.core.icon(), "ja-caps");
    h.tap(keysym::CAPS_LOCK, modifier::LOCK);
    assert_eq!(h.core.icon(), "ja-a");
}

#[test]
fn switching_between_same_language_apps_resets_shift_english() {
    let mut h = CoreHarness::new();
    h.core.focus_app("wechat", false);
    h.core.select_language(Lang::Chinese);
    h.core.focus_app("browser", false);
    h.core.select_language(Lang::Chinese);
    h.shift_tap(SHIFT_L);
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "zh-a");

    h.press(SHIFT_L, 0);
    h.core.focus_app("browser", false);
    assert_eq!(h.core.language(), Lang::Chinese);
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "zh-a");
    h.advance(Duration::from_millis(100));
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(h.core.latin());

    h.core.focus_app("wechat", false);
    assert_eq!(h.core.language(), Lang::Chinese);
    assert!(!h.core.latin());
    assert_eq!(h.core.icon(), "zh");

    h.type_str("ni");
    h.press(SHIFT_L, 0);
    h.core.focus_app("browser", false);
    assert!(h
        .engine_state(Lang::Chinese)
        .lock()
        .unwrap()
        .typed
        .is_empty());
    h.advance(Duration::from_millis(100));
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(!h.core.latin());

    h.tap(keysym::CAPS_LOCK, 0);
    assert!(h.core.caps_lock());
    assert_eq!(h.core.icon(), "zh-caps");
    h.core.focus_app("wechat", false);
    assert!(h.core.caps_lock());
    assert_eq!(h.core.icon(), "zh-caps");
    assert!(h.core.latin());
    h.tap(keysym::CAPS_LOCK, modifier::LOCK);
    assert!(!h.core.caps_lock());
    assert!(!h.core.latin());
    assert_eq!(h.core.icon(), "zh");
}

#[test]
fn chinese_caps_lock_is_deterministic_and_ignores_repeat() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);
    h.core.take_notice(true);

    h.type_str("ni");
    h.press(keysym::CAPS_LOCK, 0);
    assert!(h.core.caps_lock());
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "zh-caps");
    assert_eq!(h.core.take_notice(true), "ABC");
    assert_eq!(h.core.take_commit(), "ni");

    h.press(keysym::CAPS_LOCK, 0);
    h.press(keysym::CAPS_LOCK, modifier::LOCK);
    assert!(h.core.caps_lock());
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "zh-caps");
    assert_eq!(h.core.take_notice(true), "");
    h.release(keysym::CAPS_LOCK, modifier::LOCK);

    h.press(SHIFT_L, modifier::LOCK);
    h.advance(Duration::from_millis(100));
    h.release(SHIFT_L, modifier::SHIFT | modifier::LOCK);
    assert!(h.core.caps_lock());
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "zh-caps");
    assert_eq!(h.core.take_notice(true), "");

    h.tap(keysym::CAPS_LOCK, modifier::LOCK);
    assert!(!h.core.caps_lock());
    assert!(!h.core.latin());
    assert_eq!(h.core.icon(), "zh");
    assert_eq!(h.core.take_notice(true), "中");

    // Shift-English (abc) -> Caps Lock ON (ABC) -> Caps Lock OFF -> restores Shift-English (abc).
    h.shift_tap(SHIFT_L);
    assert_eq!(h.core.icon(), "zh-a");
    assert_eq!(h.core.take_notice(true), "abc");
    h.tap(keysym::CAPS_LOCK, 0);
    assert_eq!(h.core.icon(), "zh-caps");
    assert_eq!(h.core.take_notice(true), "ABC");
    h.tap(keysym::CAPS_LOCK, modifier::LOCK);
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "zh-a");
    assert_eq!(h.core.take_notice(true), "abc");

    h.tap(keysym::CAPS_LOCK, 0);
    assert!(h.core.caps_lock());
    assert!(!h.tap(b'a' as u32, 0));
    assert!(!h.core.caps_lock());
    assert!(h.core.latin());
    h.tap(keysym::CAPS_LOCK, 0);
    h.core.set_caps_lock(false);
    assert!(!h.core.caps_lock());
    assert!(h.core.latin());

    h.shift_tap(SHIFT_L);
    assert!(!h.core.latin());
    assert_eq!(h.core.take_notice(true), "中");

    // Caps Lock turned ON in English, then switching to Chinese and turning it OFF must NOT invert to abc.
    h.core.select_language(Lang::English);
    h.tap(keysym::CAPS_LOCK, 0);
    h.core.select_language(Lang::Chinese);
    h.core.take_notice(true);
    assert!(h.core.caps_lock());
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "zh-caps");
    h.tap(keysym::CAPS_LOCK, modifier::LOCK);
    assert!(!h.core.caps_lock());
    assert!(!h.core.latin());
    assert_eq!(h.core.icon(), "zh");
    assert_eq!(h.core.take_notice(true), "中");

    // Caps Lock turned OFF externally.
    h.tap(keysym::CAPS_LOCK, 0);
    assert!(h.core.caps_lock());
    assert!(h.core.latin());
    assert!(h.tap(b'n' as u32, 0));
    assert!(!h.core.caps_lock());
    assert!(!h.core.latin());
    assert_eq!(h.core.preedit().text(), "n");
    h.core.clear();

    // Focus-in sync after Caps Lock turned OFF outside SebType.
    h.tap(keysym::CAPS_LOCK, 0);
    assert!(h.core.caps_lock());
    assert!(h.core.latin());
    h.core.set_caps_lock(false);
    assert!(!h.core.caps_lock());
    assert!(!h.core.latin());
    assert_eq!(h.core.icon(), "zh");
    assert!(h.tap(b'n' as u32, 0));
    assert_eq!(h.core.preedit().text(), "n");
    h.core.clear();

    // Focus-in sync with Caps Lock already OFF preserves ordinary Shift-English (abc).
    h.shift_tap(SHIFT_L);
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "zh-a");
    h.core.set_caps_lock(false);
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "zh-a");
    h.shift_tap(SHIFT_L);
    assert!(!h.core.latin());

    // Ctrl+CapsLock / Alt+CapsLock chords do not toggle Chinese English mode.
    h.tap(keysym::CAPS_LOCK, modifier::CTRL);
    h.tap(keysym::CAPS_LOCK, modifier::ALT);
    assert!(!h.core.caps_lock());
    assert!(!h.core.latin());
}

#[test]
fn shift_tap_guards_against_chords_mouse_repeat_and_focus_changes() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);

    for m in [
        modifier::ALT,
        modifier::CTRL,
        modifier::SUPER,
        modifier::NO_TAP,
    ] {
        h.press(SHIFT_L, 0);
        h.advance(Duration::from_millis(100));
        h.release(SHIFT_L, modifier::SHIFT | m);
        assert!(!h.core.latin(), "mods={m}");
    }

    h.press(SHIFT_L, modifier::NO_TAP);
    h.advance(Duration::from_millis(100));
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(!h.core.latin());

    // Shift held past kShiftTap with repeated Shift key-down events.
    h.press(SHIFT_L, 0);
    h.advance(Duration::from_millis(350));
    h.press(SHIFT_L, 0);
    h.advance(Duration::from_millis(200));
    h.press(SHIFT_L, 0);
    h.advance(Duration::from_millis(50));
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(!h.core.latin());

    // Both Shift keys held together.
    h.press(SHIFT_L, 0);
    h.press(SHIFT_R, modifier::SHIFT);
    h.advance(Duration::from_millis(100));
    h.release(SHIFT_R, modifier::SHIFT);
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(!h.core.latin());

    // cancel_shift() and focus_out() disarm a pending Shift press.
    h.press(SHIFT_L, 0);
    h.core.cancel_shift();
    h.advance(Duration::from_millis(100));
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(!h.core.latin());

    h.press(SHIFT_L, 0);
    h.core.focus_out();
    h.advance(Duration::from_millis(100));
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(!h.core.latin());

    // Fast typing rollover still triggers cleanly.
    h.press(b'a' as u32, 0);
    h.press(SHIFT_L, 0);
    h.advance(Duration::from_millis(40));
    h.release(b'a' as u32, 0);
    h.advance(Duration::from_millis(40));
    h.release(SHIFT_L, modifier::SHIFT);
    assert!(h.core.latin());
}

#[test]
fn ctrl_shift_f_toggles_traditional_in_chinese_only() {
    let mut h = CoreHarness::new();
    h.chord(modifier::CTRL | modifier::SHIFT, b'F' as u32);
    assert!(!h.core.alternate());
    h.core.select_language(Lang::Chinese);
    h.core.take_notice(false);
    h.chord(modifier::CTRL | modifier::SHIFT, b'F' as u32);
    assert!(h.core.alternate());
    assert_eq!(h.core.take_notice(false), "");
    assert_eq!(
        h.menu_labels(),
        vec![
            "English",
            "中文 (拼音)",
            "日本語",
            "-",
            "繁 → 简\tCtrl+Shift+F",
            "-"
        ]
    );
    h.chord(modifier::CTRL | modifier::SHIFT, b'f' as u32);
    assert!(!h.core.alternate());
    h.shift_tap(SHIFT_L);
    h.chord(modifier::CTRL | modifier::SHIFT, b'F' as u32);
    assert!(h.core.alternate());
    assert!(!h.press(b'f' as u32, modifier::CTRL));
}

#[test]
fn system_language_first_locale_set_picks_it_like_configurator() {
    let pick = |env: &[(&str, &str)]| {
        system_language_with(|var| {
            env.iter()
                .find(|&&(k, _)| k == var)
                .map(|&(_, v)| v.to_owned())
        })
    };
    assert_eq!(pick(&[]), Lang::English);
    assert_eq!(pick(&[("LANG", "zh_CN.UTF-8")]), Lang::Chinese);
    assert_eq!(
        pick(&[("LANGUAGE", "ja:en"), ("LANG", "zh_CN.UTF-8")]),
        Lang::Japanese
    );
    assert_eq!(
        pick(&[
            ("LANGUAGE", ""),
            ("LC_ALL", "de_DE.UTF-8"),
            ("LANG", "ja_JP.UTF-8")
        ]),
        Lang::English
    );
    assert_eq!(
        pick(&[("LC_MESSAGES", "zh_TW.UTF-8"), ("LANG", "C.UTF-8")]),
        Lang::Chinese
    );
}

#[test]
fn popup_words_follow_system_language() {
    let mut h = CoreHarness::new();
    h.core.set_ui_language(Lang::Chinese);
    h.core.select_language(Lang::Japanese);
    assert_eq!(h.core.take_notice(false), "日本語（平假名）");
    h.core.set_ui_language(Lang::Japanese);
    h.core.select_language(Lang::Chinese);
    h.shift_tap(SHIFT_L);
    assert_eq!(h.core.take_notice(false), "中文 (拼音)（英字）");
}

#[test]
fn a_language_that_is_not_ready_greys_its_key_and_says_so_once() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);
    h.core.take_notice(false);
    h.engine_state(Lang::Chinese).lock().unwrap().deploying = true;
    assert_eq!(h.core.icon(), "zh-wait");
    assert!(!h.tap(b'n' as u32, 0));
    assert_eq!(
        h.core.take_notice(true),
        "中文 (拼音) is getting ready: letters go in as typed"
    );
    assert!(!h.tap(b'i' as u32, 0));
    h.chord(modifier::CTRL, b'c' as u32);
    assert_eq!(h.core.take_notice(false), "");
    h.engine_state(Lang::Chinese).lock().unwrap().deploying = false;
    assert_eq!(h.core.icon(), "zh");
    assert!(h.tap(b'n' as u32, 0));
    assert_eq!(h.core.take_notice(false), "");
    h.engine_state(Lang::Chinese).lock().unwrap().typed.clear();
    h.engine_state(Lang::Chinese).lock().unwrap().deploying = true;
    h.tap(b'h' as u32, 0);
    assert_eq!(
        h.core.take_notice(false),
        "中文 (拼音) is getting ready: letters go in as typed"
    );

    h.core.set_ui_language(Lang::Chinese);
    h.core.select_language(Lang::Japanese);
    h.core.take_notice(false);
    h.engine_state(Lang::Japanese).lock().unwrap().loaded = false;
    assert_eq!(h.core.icon(), "hira-off");
    assert!(!h.tap(b'k' as u32, 0));
    assert_eq!(h.core.take_notice(false), "日本語暂不可用 · 按英文字母输入");

    h.engine_state(Lang::Japanese).lock().unwrap().loaded = true;
    h.type_str("ka");
    assert_eq!(h.core.icon_for(Lang::Chinese), "zh-wait");
    assert_eq!(h.core.icon_for(Lang::Japanese), "hira");
    assert_eq!(h.core.language(), Lang::Japanese);
    assert_eq!(h.core.preedit().segments.len(), 1);
}

#[test]
fn chores_wait_until_typing_is_idle() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);
    h.type_str("ni");
    let zh = h.engine_state(Lang::Chinese);
    let done: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));

    {
        let done = Arc::clone(&done);
        h.core.when_idle(Chore::Save, move |core| {
            done.lock().unwrap().push("save");
            if let Some(e) = core.running(Lang::Chinese) {
                e.clear();
            }
        });
    }
    {
        let done = Arc::clone(&done);
        let zh = Arc::clone(&zh);
        h.core.when_idle(Chore::Deploy, move |_core| {
            done.lock().unwrap().push("deploy");
            zh.lock().unwrap().deploying = true;
        });
    }
    {
        let done = Arc::clone(&done);
        h.core.when_idle(Chore::Save, move |core| {
            done.lock().unwrap().push("save");
            if let Some(e) = core.running(Lang::Chinese) {
                e.clear();
            }
        });
    }

    h.advance(Duration::from_secs(3600));
    assert!(h.core.run_chores()); // composing
    h.type_str("hao");
    assert_eq!(h.core.preedit().text(), "nihao");
    h.tap(b' ' as u32, 0);
    h.advance(Duration::from_secs(4));
    assert!(h.core.run_chores()); // last key too recent
    assert!(done.lock().unwrap().is_empty());
    h.advance(Duration::from_secs(1));
    assert!(h.core.run_chores());
    assert_eq!(*done.lock().unwrap(), vec!["deploy"]);
    assert!(h.core.run_chores()); // deploying
    zh.lock().unwrap().deploying = false;
    assert!(!h.core.run_chores());
    assert_eq!(*done.lock().unwrap(), vec!["deploy", "save"]);
    assert_eq!(h.core.take_commit(), "nihao0");
}

#[test]
fn alt_grave_switches_kana_before_typing_and_not_in_english() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Japanese);
    assert_eq!(h.core.take_notice(true), "あ (Hiragana)");
    assert_eq!(h.core.icon(), "hira");
    assert_eq!(
        h.menu_labels(),
        vec![
            "English",
            "中文 (拼音)",
            "日本語",
            "-",
            "あ → ア\tAlt+`",
            "-"
        ]
    );
    h.chord(modifier::ALT, b'`' as u32);
    assert_eq!(h.core.icon(), "kata");
    assert_eq!(h.core.take_notice(false), "");
    h.shift_tap(SHIFT_L);
    h.chord(modifier::ALT, b'`' as u32);
    assert_eq!(h.core.icon(), "ja-a");
    h.shift_tap(SHIFT_L);
    assert_eq!(h.core.icon(), "kata");
    h.type_str("ka");
    assert!(!h.press(b'`' as u32, modifier::ALT));
    h.core.activate(&MenuItem::switch(""));
    assert_eq!(h.core.icon(), "hira");
}

#[test]
fn pages_six_candidates_and_click_picks_on_page() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);
    h.type_str("shi");
    let mut p = h.core.page();
    assert_eq!(p.items.len(), 6);
    assert_eq!(p.labels, vec!["1 ", "2 ", "3 ", "4 ", "5 ", "6 "]);
    assert!(!p.has_prev);
    assert!(p.has_next);
    assert_eq!(p.cursor, 0);
    h.core.change_page(true);
    p = h.core.page();
    assert_eq!(p.items[0].text, "shi6");
    assert!(p.has_prev);
    h.core.change_page(true);
    h.core.change_page(true);
    p = h.core.page();
    assert_eq!(p.items.len(), 2);
    assert!(!p.has_next);
    h.core.change_page(true);
    assert_eq!(h.core.page().items[0].text, "shi18");
    h.core.change_page(false);
    h.core.select(2);
    assert_eq!(h.core.take_commit(), "shi14");
    assert!(h.core.page().is_empty());
}

#[test]
fn bar_lists_candidates_unpaged_and_tap_commits_one() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);
    assert!(h.core.candidates(100).is_empty());
    h.type_str("ni");
    let all = h.core.candidates(100);
    assert_eq!(all.len(), 20);
    assert_eq!(all[7].text, "ni7");
    assert_eq!(h.core.candidates(3).len(), 3);
    assert_eq!(h.core.highlighted(), 0);
    h.core.select_candidate(13);
    assert_eq!(h.core.take_commit(), "ni13");
    assert!(h.core.candidates(100).is_empty());
}

#[test]
fn candidate_window_and_highlight_candidate() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);
    h.type_str("shi");
    assert_eq!(h.core.page_size(), 6);

    let (w0, has_more) = h.core.candidate_window(0, 12);
    assert_eq!(w0.len(), 12);
    assert!(has_more);
    assert_eq!(w0.first().unwrap().text, "shi0");
    assert_eq!(w0.last().unwrap().text, "shi11");

    let (w1, has_more) = h.core.candidate_window(12, 12);
    assert_eq!(w1.len(), 8);
    assert!(!has_more);
    assert_eq!(w1.first().unwrap().text, "shi12");
    assert_eq!(w1.last().unwrap().text, "shi19");

    h.core.highlight_candidate(14);
    assert_eq!(h.core.highlighted(), 14);
    let p = h.core.page();
    assert_eq!(p.cursor, 2);
    assert_eq!(p.items[2].text, "shi14");
}

#[test]
fn expanded_grid_navigation_active_row_digits_variable_paging_and_esc_collapse() {
    let mut st = ExpandedGridState::new();
    st.enter(0, 1, 360.0);
    assert!(st.active());
    assert_eq!(st.page_start(), 0);
    assert_eq!(st.cursor(), 1);
    assert_eq!(st.locked_width(), 360.0);

    let p0 = ExpandedGridMetrics {
        visible_count: 12,
        grid_cols: 0,
        rows: vec![
            ExpandedRow { start: 0, end: 4 },
            ExpandedRow { start: 4, end: 7 },
            ExpandedRow { start: 7, end: 12 },
        ],
        cell_center_x: vec![
            40.0, 120.0, 200.0, 280.0, 50.0, 160.0, 270.0, 30.0, 90.0, 150.0, 210.0, 270.0,
        ],
    };
    st.set_fetch_result(30, true);
    assert!(!st.has_prev());
    assert!(st.has_next(p0.visible_count));
    assert_eq!(st.apply_metrics(&p0), 1);

    let mut r = st.handle_key(&Key::press(keysym::DOWN, 0), &p0, 6);
    assert_eq!(r.kind, ExpandedKeyKind::Redraw);
    assert_eq!(st.cursor(), 5);
    assert_eq!(
        st.handle_key(&Key::release(keysym::DOWN, 0), &p0, 6).kind,
        ExpandedKeyKind::Swallow
    );

    r = st.handle_key(&Key::press(b'3' as u32, 0), &p0, 6);
    assert_eq!(r.kind, ExpandedKeyKind::SelectGlobal);
    assert_eq!(r.global_index, 6);

    r = st.handle_key(&Key::press(b'4' as u32, 0), &p0, 6);
    assert_eq!(r.kind, ExpandedKeyKind::Swallow);

    assert_eq!(
        st.handle_key(&Key::press(keysym::DOWN, 0), &p0, 6).kind,
        ExpandedKeyKind::Redraw
    );
    assert_eq!(st.cursor(), 9);
    r = st.handle_key(&Key::press(keysym::DOWN, 0), &p0, 6);
    assert_eq!(r.kind, ExpandedKeyKind::FetchPage);
    assert_eq!(st.page_start(), 12);
    assert!(st.has_prev());

    let p1 = ExpandedGridMetrics {
        visible_count: 10,
        grid_cols: 0,
        rows: vec![
            ExpandedRow { start: 0, end: 5 },
            ExpandedRow { start: 5, end: 10 },
        ],
        cell_center_x: vec![
            30.0, 90.0, 150.0, 210.0, 270.0, 30.0, 90.0, 150.0, 210.0, 270.0,
        ],
    };
    st.set_fetch_result(10, false);
    assert!(!st.has_next(p1.visible_count));
    assert_eq!(st.apply_metrics(&p1), 2);
    assert_eq!(st.global_cursor(), 14);

    r = st.handle_key(&Key::press(b' ' as u32, 0), &p1, 6);
    assert_eq!(r.kind, ExpandedKeyKind::SelectGlobal);
    assert_eq!(r.global_index, 14);
    r = st.handle_key(&Key::press(keysym::RETURN, 0), &p1, 6);
    assert_eq!(r.kind, ExpandedKeyKind::SelectGlobal);
    assert_eq!(r.global_index, 14);

    r = st.handle_key(&Key::press(b'-' as u32, 0), &p1, 6);
    assert_eq!(r.kind, ExpandedKeyKind::FetchPage);
    assert_eq!(st.page_start(), 0);
    assert_eq!(st.apply_metrics(&p0), 0);

    st.handle_key(&Key::press(keysym::RIGHT, 0), &p0, 6);
    st.handle_key(&Key::press(keysym::RIGHT, 0), &p0, 6);
    st.handle_key(&Key::press(keysym::RIGHT, 0), &p0, 6);
    assert_eq!(st.cursor(), 3);
    st.handle_key(&Key::press(keysym::RIGHT, 0), &p0, 6);
    assert_eq!(st.cursor(), 4);
    st.handle_key(&Key::press(keysym::LEFT, 0), &p0, 6);
    assert_eq!(st.cursor(), 3);

    r = st.handle_key(&Key::press(keysym::ESCAPE, 0), &p0, 6);
    assert_eq!(r.kind, ExpandedKeyKind::Collapse);
    assert_eq!(r.global_index, 3);

    assert_eq!(
        st.handle_key(&Key::press(b'a' as u32, 0), &p0, 6).kind,
        ExpandedKeyKind::PassThrough
    );
}

#[test]
fn expanded_grid_backward_paging_from_mid_offset_bounds_before_previous_page_start() {
    let mut st = ExpandedGridState::new();
    st.enter(6, 6, 360.0);
    assert_eq!(st.page_start(), 6);
    assert_eq!(st.fetch_count(), EXPANDED_FETCH_COUNT);
    assert!(st.has_prev());

    let page_at_6 = ExpandedGridMetrics {
        visible_count: 12,
        grid_cols: 0,
        rows: vec![
            ExpandedRow { start: 0, end: 6 },
            ExpandedRow { start: 6, end: 12 },
        ],
        cell_center_x: vec![
            30.0, 90.0, 150.0, 210.0, 270.0, 330.0, 30.0, 90.0, 150.0, 210.0, 270.0, 330.0,
        ],
    };
    st.set_fetch_result(30, true);
    assert_eq!(st.apply_metrics(&page_at_6), 0);

    let mut r = st.handle_key(&Key::press(keysym::LEFT, 0), &page_at_6, 6);
    assert_eq!(r.kind, ExpandedKeyKind::FetchPage);
    assert_eq!(st.page_start(), 0);
    assert_eq!(st.fetch_count(), 6);

    let bounded_prev = ExpandedGridMetrics {
        visible_count: 6,
        grid_cols: 0,
        rows: vec![ExpandedRow { start: 0, end: 6 }],
        cell_center_x: vec![30.0, 90.0, 150.0, 210.0, 270.0, 330.0],
    };
    st.set_fetch_result(6, true);
    assert_eq!(st.apply_metrics(&bounded_prev), 5);
    assert_eq!(st.global_cursor(), 5);
    assert!(st.has_next(bounded_prev.visible_count));

    r = st.handle_key(&Key::press(keysym::RIGHT, 0), &bounded_prev, 6);
    assert_eq!(r.kind, ExpandedKeyKind::FetchPage);
    assert_eq!(st.page_start(), 6);
    assert_eq!(st.fetch_count(), EXPANDED_FETCH_COUNT);
    st.set_fetch_result(30, true);
    assert_eq!(st.apply_metrics(&page_at_6), 0);

    st.handle_key(&Key::press(keysym::RIGHT, 0), &page_at_6, 6);
    st.handle_key(&Key::press(keysym::RIGHT, 0), &page_at_6, 6);
    assert_eq!(st.cursor(), 2);
    r = st.handle_key(&Key::press(keysym::UP, 0), &page_at_6, 6);
    assert_eq!(r.kind, ExpandedKeyKind::FetchPage);
    assert_eq!(st.page_start(), 0);
    assert_eq!(st.fetch_count(), 6);
    st.set_fetch_result(6, true);
    assert_eq!(st.apply_metrics(&bounded_prev), 2);
    assert_eq!(st.global_cursor(), 2);
}

#[test]
fn expanded_grid_backward_paging_aligns_end_when_capacity_smaller_than_offset() {
    let mut st = ExpandedGridState::new();
    st.enter(12, 12, 360.0);
    let page_at_12 = ExpandedGridMetrics {
        visible_count: 12,
        grid_cols: 0,
        rows: vec![
            ExpandedRow { start: 0, end: 6 },
            ExpandedRow { start: 6, end: 12 },
        ],
        cell_center_x: vec![
            30.0, 90.0, 150.0, 210.0, 270.0, 330.0, 30.0, 90.0, 150.0, 210.0, 270.0, 330.0,
        ],
    };
    st.set_fetch_result(30, true);
    assert_eq!(st.apply_metrics(&page_at_12), 0);

    let r = st.handle_key(&Key::press(keysym::LEFT, 0), &page_at_12, 6);
    assert_eq!(r.kind, ExpandedKeyKind::FetchPage);
    assert_eq!(st.page_start(), 0);
    assert_eq!(st.fetch_count(), 12);

    st.set_fetch_result(12, true);
    assert!(st.needs_backward_align(10));
    let trim = st.align_backward_trim(10);
    assert_eq!(trim, 2);
    assert_eq!(st.page_start(), 2);

    let aligned = ExpandedGridMetrics {
        visible_count: 10,
        grid_cols: 0,
        rows: vec![
            ExpandedRow { start: 0, end: 5 },
            ExpandedRow { start: 5, end: 10 },
        ],
        cell_center_x: vec![
            30.0, 90.0, 150.0, 210.0, 270.0, 30.0, 90.0, 150.0, 210.0, 270.0,
        ],
    };
    assert!(!st.needs_backward_align(10));
    assert_eq!(st.align_backward_trim(10), 0);
    assert_eq!(st.apply_metrics(&aligned), 9);
    assert_eq!(st.global_cursor(), 11);
    assert!(st.has_prev());
    assert!(st.has_next(10));
}

#[test]
fn expanded_grid_pack_uniform_columns_spanning_and_extreme_lengths() {
    let zh_mixed: Vec<f32> = vec![
        38.0, 38.0, 38.0, 38.0, 38.0, 38.0, 38.0, 38.0, 19.0, 19.0, 19.0, 19.0, 19.0, 19.0, 19.0,
        19.0, 76.0,
    ];
    let zh_grid = pack_expanded_grid(&zh_mixed, 402.0, 19.0, 19.0, 10.0, 5, 0);
    assert_eq!(zh_grid.cols, 6);
    assert_eq!(zh_grid.col_left[0], 0.0);
    assert_eq!(*zh_grid.col_right.last().unwrap(), 402.0);
    for k in 0..(zh_grid.cols as usize - 1) {
        assert_eq!(zh_grid.col_left[k + 1] - zh_grid.col_right[k], 10.0);
    }
    assert_eq!(zh_grid.rows.len(), 3);
    for col in 0..6 {
        assert_eq!(zh_grid.cells[col].left, zh_grid.cells[6 + col].left);
        assert_eq!(zh_grid.cells[col].right, zh_grid.cells[6 + col].right);
    }
    assert_eq!(zh_grid.cells[16].col, 4);
    assert_eq!(zh_grid.cells[16].span, 2);
    assert_eq!(zh_grid.cells[16].right, 402.0);

    let zh_single = vec![19.0f32; 36];
    let single_grid = pack_expanded_grid(&zh_single, 288.0, 19.0, 19.0, 10.0, 5, 0);
    assert_eq!(single_grid.cols, 6);
    assert_eq!(single_grid.rows.len(), 5);
    assert_eq!(single_grid.cells.len(), 30);

    let en_extreme: Vec<f32> = vec![
        30.0, 35.0, 55.0, 50.0, 48.0, 32.0, 170.0, 26.0, 480.0, 40.0, 42.0, 44.0, 46.0,
    ];
    let en_grid = pack_expanded_grid(&en_extreme, 360.0, 19.0, 19.0, 10.0, 5, 0);
    assert!(en_grid.cols >= 4);
    assert!(en_grid.cols <= EXPANDED_MAX_COLS);
    assert_eq!(en_grid.cells[0].span, 1);
    assert!(en_grid.cells[6].span > 1);
    assert!(en_grid.cells[6].span < en_grid.cols);
    assert_eq!(en_grid.cells[8].col, 0);
    assert_eq!(en_grid.cells[8].span, en_grid.cols);
    assert_eq!(en_grid.cells[8].left, 0.0);
    assert_eq!(en_grid.cells[8].right, 360.0);

    let many = vec![19.0f32; 60];
    let wide_grid = pack_expanded_grid(&many, 1200.0, 19.0, 19.0, 10.0, 5, 0);
    assert_eq!(wide_grid.cols, EXPANDED_MAX_COLS);
    assert_eq!(wide_grid.cells.len(), 45);
}

#[test]
fn expanded_grid_page_down_page_up_preserves_original_column_density_and_page_boundary() {
    let all_widths: Vec<f32> = vec![
        84.0, 84.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0, 21.0,
    ];
    let to_metrics = |g: &ExpandedGridLayout| ExpandedGridMetrics {
        visible_count: g.cells.len() as i32,
        grid_cols: g.cols,
        rows: g.rows.clone(),
        cell_center_x: g.cells.iter().map(|c| (c.left + c.right) * 0.5).collect(),
    };

    let mut st = ExpandedGridState::new();
    st.enter(0, 0, 160.0);
    st.set_fetch_result(all_widths.len() as i32, false);

    let p0 = pack_expanded_grid(&all_widths, 136.0, 25.0, 21.0, 10.0, 5, st.forced_cols());
    assert_eq!(p0.cols, 2);
    assert_eq!(p0.cells.len(), 8);
    let m0 = to_metrics(&p0);
    assert_eq!(st.apply_metrics(&m0), 0);

    let mut res = st.handle_key(&Key::press(b'=' as u32, 0), &m0, 6);
    assert_eq!(res.kind, ExpandedKeyKind::FetchPage);
    assert_eq!(st.page_start(), 8);
    assert_eq!(st.forced_cols(), 0);
    let p1_slice = &all_widths[8..];
    st.set_fetch_result(p1_slice.len() as i32, false);
    let p1 = pack_expanded_grid(p1_slice, 136.0, 25.0, 21.0, 10.0, 5, st.forced_cols());
    let m1 = to_metrics(&p1);
    assert_eq!(st.apply_metrics(&m1), 0);

    res = st.handle_key(&Key::press(b'-' as u32, 0), &m1, 6);
    assert_eq!(res.kind, ExpandedKeyKind::FetchPage);
    assert_eq!(st.page_start(), 0);
    assert_eq!(st.fetch_count(), 8);
    assert_eq!(st.forced_cols(), 2);

    let back_slice = &all_widths[..st.fetch_count() as usize];
    st.set_fetch_result(back_slice.len() as i32, true);
    let p0_back = pack_expanded_grid(back_slice, 136.0, 25.0, 21.0, 10.0, 5, st.forced_cols());
    assert_eq!(p0_back.cols, 2);
    assert_eq!(p0_back.cells.len(), 8);
    assert!(!st.needs_backward_align(p0_back.cells.len() as i32));
    assert_eq!(st.align_backward_trim(p0_back.cells.len() as i32), 0);
    assert_eq!(st.page_start(), 0);

    let m0_back = to_metrics(&p0_back);
    assert_eq!(st.apply_metrics(&m0_back), 0);
    res = st.handle_key(&Key::press(keysym::DOWN, 0), &m0_back, 6);
    assert_eq!(res.kind, ExpandedKeyKind::Redraw);
    assert_eq!(st.forced_cols(), 2);
}

#[test]
fn a_field_that_must_not_learn_turns_learning_off_in_every_engine() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);
    h.core.key(&Key::press(b'a' as u32, 0));
    h.core.set_field(Field::Password, false);
    assert_eq!(
        h.engine_state(Lang::Chinese).lock().unwrap().field,
        Field::Password
    );
    assert!(!h.engine_state(Lang::Chinese).lock().unwrap().learning);
    h.core.select_language(Lang::Japanese);
    h.core.key(&Key::press(b'a' as u32, 0));
    assert_eq!(
        h.engine_state(Lang::Japanese).lock().unwrap().field,
        Field::Password
    );
    assert!(!h.engine_state(Lang::Japanese).lock().unwrap().learning);
    h.core.set_field(Field::Text, true);
    assert!(h.engine_state(Lang::Chinese).lock().unwrap().learning);
    let incognito = Settings {
        learning: false,
        ..Settings::default()
    };
    h.core.set_settings(incognito);
    assert!(!h.engine_state(Lang::Japanese).lock().unwrap().learning);
}

#[test]
fn settings_keeps_only_options_that_are_set() {
    assert_eq!(
        Settings::default().serialize(),
        "[Languages]\nOrder=en,zh,ja\n"
    );
    let conf = concat!(
        "[Languages]\nOrder=en,zh\n",
        "[Chinese]\nTraditional=true\nEmoji=false\n",
        "[Japanese]\nHalfWidthSpace=true\n",
        "[Candidates]\nPinyinRow=0\n",
        "[Learning]\nOn=false\n"
    );
    let s = Settings::parse(conf);
    assert_eq!(s.traditional, Some(true));
    assert_eq!(s.full_width_punctuation, None);
    assert_eq!(s.emoji, Some(false));
    assert_eq!(s.half_width_space, Some(true));
    assert!(!s.pinyin_row);
    assert!(Settings::default().pinyin_row);
    assert!(!s.learning);
    assert_eq!(s.serialize(), conf);
}

#[test]
fn settings_wubi_order_legacy_migration_and_fuzzy_round_trip() {
    assert_eq!(
        Settings::default().languages,
        vec![Lang::English, Lang::Chinese, Lang::Japanese]
    );
    assert_eq!(
        Settings::default().serialize(),
        "[Languages]\nOrder=en,zh,ja\n"
    );

    // Explicit simultaneous Pinyin + Wubi round-trips cleanly.
    let both_conf = "[Languages]\nOrder=en,zh,wb,ja\n";
    let both = Settings::parse(both_conf);
    assert_eq!(
        both.languages,
        vec![Lang::English, Lang::Chinese, Lang::Wubi, Lang::Japanese]
    );
    assert_eq!(both.serialize(), both_conf);

    // Legacy [Chinese] Scheme=wubi86 migrates zh -> wb in-place when wb is absent, and omits Scheme on serialize.
    let wubi = Settings::parse("[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=wubi86\n");
    assert_eq!(
        wubi.languages,
        vec![Lang::English, Lang::Wubi, Lang::Japanese]
    );
    assert_eq!(wubi.serialize(), "[Languages]\nOrder=en,wb,ja\n");

    // Case/whitespace tolerance on legacy Scheme=wubi86 without [Languages] section.
    assert_eq!(
        Settings::parse("[Chinese]\nScheme=Wubi86\n").languages,
        vec![Lang::English, Lang::Wubi, Lang::Japanese]
    );
    assert_eq!(
        Settings::parse("[Chinese]\nScheme= wubi86 \n").languages,
        vec![Lang::English, Lang::Wubi, Lang::Japanese]
    );
    // When wb is already listed alongside zh, legacy Scheme=wubi86 does not remove zh.
    assert_eq!(
        Settings::parse("[Languages]\nOrder=en,zh,wb,ja\n[Chinese]\nScheme=wubi86\n").languages,
        vec![Lang::English, Lang::Chinese, Lang::Wubi, Lang::Japanese]
    );
    // When zh was disabled, legacy Scheme=wubi86 does not add wb.
    assert_eq!(
        Settings::parse("[Languages]\nOrder=en,ja\n[Chinese]\nScheme=wubi86\n").languages,
        vec![Lang::English, Lang::Japanese]
    );
    // Non-wubi86 Scheme values keep default zh.
    assert_eq!(
        Settings::parse("[Chinese]\nScheme=wubi\n").languages,
        vec![Lang::English, Lang::Chinese, Lang::Japanese]
    );
    let py = Settings::parse("[Chinese]\nScheme=pinyin\n");
    assert_eq!(
        py.languages,
        vec![Lang::English, Lang::Chinese, Lang::Japanese]
    );
    assert_eq!(py.serialize(), "[Languages]\nOrder=en,zh,ja\n");
    assert_eq!(
        Settings::parse("[Chinese]\nScheme=unknown\n").languages,
        vec![Lang::English, Lang::Chinese, Lang::Japanese]
    );

    let fuzzy_conf = "[Languages]\nOrder=en,zh,ja\n[Chinese]\nFuzzy=z_zh,an_ang\n";
    let fz = Settings::parse(fuzzy_conf);
    assert_eq!(fz.fuzzy_pinyin, fuzzy::Z_ZH | fuzzy::AN_ANG);
    assert_eq!(fz.serialize(), fuzzy_conf);

    // [Wubi] PinyinFallback (default true) & DynamicFreq (default false): omit defaults cleanly,
    // persist non-defaults, and honor last-key-wins when appended (e.g. Android changeSettings).
    assert_eq!(Settings::default().wubi_pinyin_fallback, None);
    assert_eq!(Settings::default().wubi_dynamic_freq, None);

    let wubi_opts_conf =
        "[Languages]\nOrder=en,wb,ja\n[Wubi]\nPinyinFallback=false\nDynamicFreq=true\n";
    let wubi_opts = Settings::parse(wubi_opts_conf);
    assert_eq!(wubi_opts.wubi_pinyin_fallback, Some(false));
    assert_eq!(wubi_opts.wubi_dynamic_freq, Some(true));
    assert_eq!(wubi_opts.serialize(), wubi_opts_conf);

    let wubi_reset = Settings::parse(&format!(
        "{wubi_opts_conf}[Wubi]\nPinyinFallback=true\nDynamicFreq=false\n"
    ));
    assert_eq!(wubi_reset.wubi_pinyin_fallback, Some(true));
    assert_eq!(wubi_reset.wubi_dynamic_freq, Some(false));
    assert_eq!(wubi_reset.serialize(), "[Languages]\nOrder=en,wb,ja\n");
}

#[test]
fn wubi_icons_notices_shared_traditional_and_caps_isolation() {
    let mut h = CoreHarness::new();
    h.core
        .set_settings(Settings::parse("[Languages]\nOrder=en,zh,wb,ja\n"));

    // Distinct compact/full notices, icons, and shared sakura pink keycap skirt color when both are enabled.
    h.core.select_language(Lang::Chinese);
    assert_eq!(h.core.icon(), "py");
    assert_eq!(h.core.take_notice(true), "拼");
    h.core.select_language(Lang::Wubi);
    assert_eq!(h.core.icon(), "wb");
    assert_eq!(h.core.take_notice(true), "五");
    h.core.announce();
    assert_eq!(h.core.take_notice(false), "中文 (五笔)");
    assert_eq!(keycap::base("py"), keycap::base("zh"));
    assert_eq!(keycap::base("py-wait"), keycap::base("zh-wait"));
    assert_eq!(keycap::base("py-off"), keycap::base("zh-off"));
    assert_eq!(keycap::base("wb"), keycap::base("zh"));
    assert_eq!(keycap::base("wb-a"), keycap::base("zh-a"));
    assert_eq!(keycap::base("wb-caps"), keycap::base("zh-caps"));
    assert_eq!(keycap::base("wb-wait"), keycap::base("zh-wait"));
    assert_eq!(keycap::base("wb-off"), keycap::base("zh-off"));

    assert_eq!(
        h.menu_labels(),
        vec![
            "English",
            "中文 (拼音)",
            "中文 (五笔)",
            "日本語",
            "-",
            "简 → 繁\tCtrl+Shift+F",
            "-"
        ]
    );

    // Ctrl+Shift+F Traditional is shared across both Chinese (Pinyin) and Chinese (Wubi 86).
    h.chord(modifier::CTRL | modifier::SHIFT, b'F' as u32);
    assert!(h.core.alternate());
    h.core.select_language(Lang::Chinese);
    assert!(h.core.alternate());
    h.chord(modifier::CTRL | modifier::SHIFT, b'f' as u32);
    assert!(!h.core.alternate());
    h.core.select_language(Lang::Wubi);
    assert!(!h.core.alternate());
    h.core.take_notice(true);

    // Shift-tap and CapsLock work in Wubi and do not leak latin_before_caps across Pinyin <-> Wubi.
    h.shift_tap(SHIFT_L);
    assert!(h.core.latin());
    assert_eq!(h.core.icon(), "wb-a");
    assert_eq!(h.core.take_notice(true), "abc");
    h.tap(keysym::CAPS_LOCK, 0);
    assert_eq!(h.core.icon(), "wb-caps");
    assert_eq!(h.core.take_notice(true), "ABC");
    // Switch to Pinyin while CapsLock is ON -> Wubi's latin_before_caps must NOT leak to Pinyin!
    h.core.select_language(Lang::Chinese);
    h.core.take_notice(true);
    assert_eq!(h.core.icon(), "zh-caps");
    h.tap(keysym::CAPS_LOCK, modifier::LOCK);
    assert!(!h.core.caps_lock());
    assert!(!h.core.latin());
    assert_eq!(h.core.icon(), "py");
    assert_eq!(h.core.take_notice(true), "拼");

    // Not-ready icons & notices for Wubi.
    h.core.select_language(Lang::Wubi);
    h.core.take_notice(false);
    h.engine_state(Lang::Wubi).lock().unwrap().deploying = true;
    assert_eq!(h.core.icon(), "wb-wait");
    assert!(!h.tap(b'g' as u32, 0));
    assert_eq!(
        h.core.take_notice(true),
        "中文 (五笔) is getting ready: letters go in as typed"
    );
    h.engine_state(Lang::Wubi).lock().unwrap().deploying = false;
    h.engine_state(Lang::Wubi).lock().unwrap().loaded = false;
    assert_eq!(h.core.icon(), "wb-off");
}

#[test]
fn dynamic_chinese_icons_and_compact_notices() {
    let menu_icon = |h: &mut CoreHarness, lang: Lang| -> String {
        h.core
            .menu()
            .into_iter()
            .find(|item| item.kind == MenuItemKind::Language && item.lang == lang)
            .expect("language item in menu")
            .icon
    };

    // 1. Pinyin-only ([en, zh, ja]): uses "zh" / "zh-wait" / "zh-off" / "中".
    let mut h = CoreHarness::new();
    h.core
        .set_settings(Settings::parse("[Languages]\nOrder=en,zh,ja\n"));
    assert!(!h.core.both_chinese_enabled());
    assert_eq!(menu_icon(&mut h, Lang::Chinese), "zh");
    h.core.select_language(Lang::Chinese);
    assert_eq!(h.core.icon(), "zh");
    assert_eq!(h.core.icon_for(Lang::Chinese), "zh");
    assert_eq!(h.core.take_notice(true), "中");
    h.engine_state(Lang::Chinese).lock().unwrap().deploying = true;
    assert_eq!(h.core.icon(), "zh-wait");
    assert_eq!(h.core.icon_for(Lang::Chinese), "zh-wait");
    h.engine_state(Lang::Chinese).lock().unwrap().deploying = false;
    h.engine_state(Lang::Chinese).lock().unwrap().loaded = false;
    assert_eq!(h.core.icon(), "zh-off");
    assert_eq!(h.core.icon_for(Lang::Chinese), "zh-off");

    // 2. Wubi-only ([en, wb, ja]): uses "zh" / "zh-wait" / "zh-off" / "中".
    let mut h = CoreHarness::new();
    h.core
        .set_settings(Settings::parse("[Languages]\nOrder=en,wb,ja\n"));
    assert!(!h.core.both_chinese_enabled());
    assert_eq!(menu_icon(&mut h, Lang::Wubi), "zh");
    h.core.select_language(Lang::Wubi);
    assert_eq!(h.core.icon(), "zh");
    assert_eq!(h.core.icon_for(Lang::Wubi), "zh");
    assert_eq!(h.core.take_notice(true), "中");
    h.engine_state(Lang::Wubi).lock().unwrap().deploying = true;
    assert_eq!(h.core.icon(), "zh-wait");
    assert_eq!(h.core.icon_for(Lang::Wubi), "zh-wait");
    h.engine_state(Lang::Wubi).lock().unwrap().deploying = false;
    h.engine_state(Lang::Wubi).lock().unwrap().loaded = false;
    assert_eq!(h.core.icon(), "zh-off");
    assert_eq!(h.core.icon_for(Lang::Wubi), "zh-off");

    // 3. Both enabled ([en, zh, wb, ja]): Pinyin uses "py" / "拼", Wubi uses "wb" / "五".
    let mut h = CoreHarness::new();
    h.core
        .set_settings(Settings::parse("[Languages]\nOrder=en,zh,wb,ja\n"));
    assert!(h.core.both_chinese_enabled());
    assert_eq!(menu_icon(&mut h, Lang::Chinese), "py");
    assert_eq!(menu_icon(&mut h, Lang::Wubi), "wb");

    h.core.select_language(Lang::Chinese);
    assert_eq!(h.core.icon(), "py");
    assert_eq!(h.core.icon_for(Lang::Chinese), "py");
    assert_eq!(h.core.take_notice(true), "拼");
    h.engine_state(Lang::Chinese).lock().unwrap().deploying = true;
    assert_eq!(h.core.icon(), "py-wait");
    assert_eq!(h.core.icon_for(Lang::Chinese), "py-wait");
    h.engine_state(Lang::Chinese).lock().unwrap().deploying = false;
    h.engine_state(Lang::Chinese).lock().unwrap().loaded = false;
    assert_eq!(h.core.icon(), "py-off");
    assert_eq!(h.core.icon_for(Lang::Chinese), "py-off");

    h.core.select_language(Lang::Wubi);
    assert_eq!(h.core.icon(), "wb");
    assert_eq!(h.core.icon_for(Lang::Wubi), "wb");
    assert_eq!(h.core.take_notice(true), "五");
    h.engine_state(Lang::Wubi).lock().unwrap().deploying = true;
    assert_eq!(h.core.icon(), "wb-wait");
    assert_eq!(h.core.icon_for(Lang::Wubi), "wb-wait");
    h.engine_state(Lang::Wubi).lock().unwrap().deploying = false;
    h.engine_state(Lang::Wubi).lock().unwrap().loaded = false;
    assert_eq!(h.core.icon(), "wb-off");
    assert_eq!(h.core.icon_for(Lang::Wubi), "wb-off");
}

#[test]
fn recent_context_scope_isolation_unnamed_rejection_lru_and_ttl_decay() {
    let now = Arc::new(Mutex::new(TimePoint::from_secs(1000)));
    let now_clone = Arc::clone(&now);
    let rc = RecentContext::new(Arc::new(move || *now_clone.lock().unwrap()));

    rc.record_turn("", "secret turn");
    rc.record_commit("", "SecretWord", "secretword", Lang::English);
    assert!(rc
        .recent_text("", RecentContext::MAX_TURN_BYTES_PER_SCOPE)
        .is_empty());
    assert_eq!(rc.recency_weight("", "SecretWord", None), 0.0);
    assert!(rc.matching_entries("", "sec", 8, None).is_empty());
    assert!(rc.is_empty());

    rc.record_turn("app.chat", "今天去北京");
    *now.lock().unwrap() += Duration::from_secs(10);
    rc.record_turn("app.chat", "明天开会");
    rc.record_turn("app.mail", "Project alpha report");
    assert_eq!(
        rc.recent_text("app.chat", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "今天去北京\n明天开会"
    );
    assert_eq!(
        rc.recent_text("app.mail", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "Project alpha report"
    );
    assert!(rc
        .recent_text("app.other", RecentContext::MAX_TURN_BYTES_PER_SCOPE)
        .is_empty());

    // Turn hard TTL = 300s.
    *now.lock().unwrap() += Duration::from_secs(289);
    assert_eq!(
        rc.recent_text("app.chat", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "今天去北京\n明天开会"
    );
    *now.lock().unwrap() += Duration::from_secs(1);
    assert_eq!(
        rc.recent_text("app.chat", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "明天开会"
    );
    *now.lock().unwrap() += Duration::from_secs(10);
    assert!(rc
        .recent_text("app.chat", RecentContext::MAX_TURN_BYTES_PER_SCOPE)
        .is_empty());

    // SessionCache exponential decay (half-life = 180s) & hard TTL = 600s.
    rc.record_commit("app.chat", "猫狗就要", "mao gou ji ya", Lang::Chinese);
    rc.record_commit("app.chat", "SebType", "sebtype", Lang::English);
    assert!((rc.recency_weight("app.chat", "猫狗就要", Some(Lang::Chinese)) - 1.0).abs() < 1e-4);
    assert_eq!(
        rc.recency_weight("app.chat", "猫狗就要", Some(Lang::English)),
        0.0
    );
    assert_eq!(
        rc.recency_weight("app.mail", "猫狗就要", Some(Lang::Chinese)),
        0.0
    );

    let by_full = rc.matching_entries("app.chat", "maogou", 8, Some(Lang::Chinese));
    assert_eq!(by_full.len(), 1);
    assert_eq!(by_full[0].text, "猫狗就要");
    let by_init = rc.matching_entries("app.chat", "mgjy", 8, Some(Lang::Chinese));
    assert_eq!(by_init.len(), 1);
    assert_eq!(by_init[0].text, "猫狗就要");
    assert!(rc
        .matching_entries("app.chat", "mgjy", 8, Some(Lang::English))
        .is_empty());
    let by_en = rc.matching_entries("app.chat", "seb", 8, Some(Lang::English));
    assert_eq!(by_en.len(), 1);
    assert_eq!(by_en[0].text, "SebType");
    assert!(rc
        .matching_entries("app.chat", "seb", 8, Some(Lang::Chinese))
        .is_empty());

    *now.lock().unwrap() += Duration::from_secs(180);
    assert!((rc.recency_weight("app.chat", "猫狗就要", None) - 0.5).abs() < 1e-3);
    *now.lock().unwrap() += Duration::from_secs(180);
    assert!((rc.recency_weight("app.chat", "猫狗就要", None) - 0.25).abs() < 1e-3);
    *now.lock().unwrap() += Duration::from_secs(239);
    assert!(rc.recency_weight("app.chat", "猫狗就要", None) > 0.0);
    *now.lock().unwrap() += Duration::from_secs(1);
    assert_eq!(rc.recency_weight("app.chat", "猫狗就要", None), 0.0);
    assert!(rc.matching_entries("app.chat", "mgjy", 8, None).is_empty());

    // LRU scope cap = 8 scopes.
    rc.clear_all();
    for i in 0..10 {
        rc.record_turn(&format!("app.{i}"), &format!("turn{i}"));
    }
    assert_eq!(rc.scope_count(), RecentContext::MAX_SCOPES);
    assert!(rc
        .recent_text("app.0", RecentContext::MAX_TURN_BYTES_PER_SCOPE)
        .is_empty());
    assert!(rc
        .recent_text("app.1", RecentContext::MAX_TURN_BYTES_PER_SCOPE)
        .is_empty());
    assert_eq!(
        rc.recent_text("app.9", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "turn9"
    );

    rc.clear_scope("app.9");
    assert!(rc
        .recent_text("app.9", RecentContext::MAX_TURN_BYTES_PER_SCOPE)
        .is_empty());
    assert_eq!(
        rc.recent_text("app.8", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "turn8"
    );
    rc.clear_all();
    assert!(rc.is_empty());
    assert!(rc
        .recent_text("app.8", RecentContext::MAX_TURN_BYTES_PER_SCOPE)
        .is_empty());
}

#[test]
fn recent_context_core_privacy_guardrails_and_turn_recording() {
    struct SpyState {
        base: FakeState,
        seen_recent: Option<Arc<RecentContext>>,
        seen_scope: String,
        scope_at_set_field: String,
        scope_at_apply_settings: String,
        forgot: bool,
        commit_on_enter: bool,
        keep_composing_on_select: bool,
        locked_prefix_preedit: bool,
        next_edit: Edit,
    }

    struct SpyEngine {
        st: Arc<Mutex<SpyState>>,
    }

    impl Engine for SpyEngine {
        fn key(&mut self, k: &Key) -> bool {
            let mut s = self.st.lock().unwrap();
            if s.commit_on_enter
                && (k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER)
                && !s.base.typed.is_empty()
            {
                let t = std::mem::take(&mut s.base.typed);
                s.base.commit.push_str(&t);
                return false;
            }
            if k.sym == keysym::BACK_SPACE || k.sym == keysym::RETURN {
                return false;
            }
            if k.sym == b' ' as u32 && !s.base.commit.is_empty() {
                return true;
            }
            if k.release || s.base.latin_on || s.base.deploying || !s.base.loaded {
                return false;
            }
            if (b'a' as u32..=b'z' as u32).contains(&k.sym)
                && (k.mods & (modifier::CTRL | modifier::ALT)) == 0
            {
                s.base.typed.push(k.sym as u8 as char);
                s.base.cursor = 0;
                return true;
            }
            if k.sym == b' ' as u32 && !s.base.typed.is_empty() {
                let cursor = s.base.cursor;
                drop(s);
                self.select_at(cursor);
                return true;
            }
            false
        }

        fn take_commit(&mut self) -> String {
            std::mem::take(&mut self.st.lock().unwrap().base.commit)
        }

        fn preedit(&mut self) -> Preedit {
            let s = self.st.lock().unwrap();
            if s.locked_prefix_preedit && !s.base.typed.is_empty() {
                return Preedit {
                    segments: vec![
                        Segment::new("猫狗", true, false),
                        Segment::new("ji ya", true, true),
                    ],
                    cursor: 0,
                };
            }
            if s.base.typed.is_empty() {
                Preedit::default()
            } else {
                Preedit {
                    segments: vec![Segment::new(s.base.typed.clone(), false, false)],
                    cursor: 0,
                }
            }
        }

        fn composing(&mut self) -> bool {
            !self.st.lock().unwrap().base.typed.is_empty()
        }

        fn input(&mut self) -> String {
            self.st.lock().unwrap().base.typed.clone()
        }

        fn flush(&mut self) {
            let mut s = self.st.lock().unwrap();
            let t = std::mem::take(&mut s.base.typed);
            s.base.commit.push_str(&t);
            s.base.commit.push('0');
        }

        fn clear(&mut self) {
            self.st.lock().unwrap().base.typed.clear();
        }

        fn page_size(&mut self) -> i32 {
            6
        }

        fn candidate_at(&mut self, i: i32) -> Option<Candidate> {
            let s = self.st.lock().unwrap();
            if s.base.typed.is_empty() || i < 0 || i >= s.base.total {
                return None;
            }
            Some(Candidate::new(format!("{}{}", s.base.typed, i)))
        }

        fn highlighted(&mut self) -> i32 {
            let s = self.st.lock().unwrap();
            if s.base.typed.is_empty() {
                -1
            } else {
                s.base.cursor
            }
        }

        fn select_at(&mut self, i: i32) {
            let (keep, locked, typed_empty) = {
                let s = self.st.lock().unwrap();
                (
                    s.keep_composing_on_select,
                    s.locked_prefix_preedit,
                    s.base.typed.is_empty(),
                )
            };
            if keep && !typed_empty {
                self.st.lock().unwrap().base.commit.push_str("今日は");
                return;
            }
            if locked && !typed_empty {
                let mut s = self.st.lock().unwrap();
                s.base.commit.push_str("猫狗鸡鸭");
                s.base.typed.clear();
                return;
            }
            if let Some(c) = self.candidate_at(i) {
                let mut s = self.st.lock().unwrap();
                s.base.commit.push_str(&c.text);
                s.base.typed.clear();
            }
        }

        fn highlight_at(&mut self, i: i32) {
            self.st.lock().unwrap().base.cursor = i;
        }

        fn latin(&mut self) -> bool {
            self.st.lock().unwrap().base.latin_on
        }

        fn set_latin(&mut self, on: bool) {
            let mut s = self.st.lock().unwrap();
            if on {
                let t = std::mem::take(&mut s.base.typed);
                s.base.commit.push_str(&t);
            }
            s.base.latin_on = on;
        }

        fn alternate(&mut self) -> bool {
            self.st.lock().unwrap().base.alt
        }

        fn set_alternate(&mut self, on: bool) {
            self.st.lock().unwrap().base.alt = on;
        }

        fn take_edit(&mut self) -> Edit {
            std::mem::take(&mut self.st.lock().unwrap().next_edit)
        }

        fn undo(&mut self) -> bool {
            self.st.lock().unwrap().next_edit = Edit {
                delete_before: 2,
                ..Default::default()
            };
            true
        }

        fn set_recent_context(&mut self, recent: Option<Arc<RecentContext>>, scope: &str) {
            let mut s = self.st.lock().unwrap();
            s.seen_recent = recent;
            s.seen_scope = scope.to_owned();
        }

        fn set_field(&mut self, f: Field) {
            let mut s = self.st.lock().unwrap();
            s.scope_at_set_field = s.seen_scope.clone();
            s.base.field = f;
        }

        fn apply_settings(&mut self, _settings: &Settings, learn: bool) {
            let mut s = self.st.lock().unwrap();
            s.scope_at_apply_settings = s.seen_scope.clone();
            s.base.learning = learn;
        }

        fn forget(&mut self) {
            self.st.lock().unwrap().forgot = true;
        }
    }

    let now = Arc::new(Mutex::new(TimePoint::from_secs(2000)));
    let now_clone = Arc::clone(&now);
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<SpyState>>>>> = Arc::new(Mutex::new(None));
    let zh_slot_clone = Arc::clone(&zh_slot);
    let mut settings = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| {
            if l != Lang::Chinese {
                return None;
            }
            let st = Arc::new(Mutex::new(SpyState {
                base: FakeState::new(),
                seen_recent: None,
                seen_scope: String::new(),
                scope_at_set_field: String::new(),
                scope_at_apply_settings: String::new(),
                forgot: false,
                commit_on_enter: false,
                keep_composing_on_select: false,
                locked_prefix_preedit: false,
                next_edit: Edit::default(),
            }));
            *zh_slot_clone.lock().unwrap() = Some(Arc::clone(&st));
            Some(Box::new(SpyEngine { st }))
        }),
        settings.clone(),
        Arc::new(move || *now_clone.lock().unwrap()),
    );

    // 1. focus_app / rebind_app do NOT auto-enable scope, and set_scope rejects "" and "wayland-unknown".
    core.focus_app("wayland-unknown", false);
    assert!(core.engine(Lang::Chinese).is_some());
    let zh_spy = Arc::clone(zh_slot.lock().unwrap().as_ref().unwrap());
    assert!(core.active_scope().is_empty());
    assert!(zh_spy.lock().unwrap().seen_scope.is_empty());
    core.focus_app("com.chat.app", false);
    assert!(core.active_scope().is_empty());
    core.rebind_app("com.chat.app2");
    assert!(core.active_scope().is_empty());
    core.set_scope("wayland-unknown", true);
    assert!(core.active_scope().is_empty());

    // Named scope forwards to engines and records commits + Enter turns.
    core.set_scope("com.chat.app", true);
    assert_eq!(zh_spy.lock().unwrap().seen_scope, "com.chat.app");
    assert!(Arc::ptr_eq(
        zh_spy.lock().unwrap().seen_recent.as_ref().unwrap(),
        core.recent_context()
    ));

    zh_spy.lock().unwrap().base.commit = "你好".to_owned();
    core.key(&Key::press(b' ' as u32, 0));
    assert_eq!(core.take_commit(), "你好");
    assert!(
        core.recent_context()
            .recency_weight("com.chat.app", "你好", Some(Lang::Chinese))
            > 0.0
    );
    core.key(&Key::press(keysym::BACK_SPACE, 0));
    zh_spy.lock().unwrap().base.commit = "们".to_owned();
    core.key(&Key::press(b' ' as u32, 0));
    assert_eq!(core.take_commit(), "们");
    core.key(&Key::press(keysym::RETURN, 0));
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "你们"
    );

    // 2. focus_app() flushes finished turn for previous scope and clears scope.
    zh_spy.lock().unwrap().base.commit = "再见".to_owned();
    core.key(&Key::press(b' ' as u32, 0));
    core.take_commit();
    core.focus_app("com.other.app", false);
    assert!(core.active_scope().is_empty());
    assert!(zh_spy.lock().unwrap().seen_scope.is_empty());
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "你们\n再见"
    );

    // 3. Scope revocation happens BEFORE set_field() / apply_settings().
    core.set_scope("com.chat.app", true);
    zh_spy.lock().unwrap().scope_at_set_field = "stale".to_owned();
    zh_spy.lock().unwrap().scope_at_apply_settings = "stale".to_owned();
    core.set_field(Field::Password, false);
    assert!(zh_spy.lock().unwrap().scope_at_set_field.is_empty());
    assert!(zh_spy.lock().unwrap().scope_at_apply_settings.is_empty());
    assert!(zh_spy.lock().unwrap().seen_scope.is_empty());
    zh_spy.lock().unwrap().base.commit = "hunter2".to_owned();
    core.key(&Key::press(b' ' as u32, 0));
    core.take_commit();
    core.key(&Key::press(keysym::RETURN, 0));
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "你们\n再见"
    );
    assert_eq!(
        core.recent_context()
            .recency_weight("com.chat.app", "hunter2", None),
        0.0
    );

    core.set_field(Field::Text, true);
    assert_eq!(zh_spy.lock().unwrap().seen_scope, "com.chat.app");
    zh_spy.lock().unwrap().scope_at_set_field = "stale".to_owned();
    core.set_field(Field::Plain, true);
    assert!(zh_spy.lock().unwrap().scope_at_set_field.is_empty());
    core.set_field(Field::Text, true);
    zh_spy.lock().unwrap().scope_at_apply_settings = "stale".to_owned();
    core.set_field(Field::Text, false);
    assert!(zh_spy.lock().unwrap().scope_at_apply_settings.is_empty());
    core.set_field(Field::Text, true);

    // 4. Unconsumed Enter while composing (English-style) flushes each line into separate turns.
    core.clear_recent_context();
    zh_spy.lock().unwrap().commit_on_enter = true;
    for b in "hello".bytes() {
        core.key(&Key::press(b as u32, 0));
    }
    core.key(&Key::press(keysym::RETURN, 0));
    assert_eq!(core.take_commit(), "hello");
    for b in "world".bytes() {
        core.key(&Key::press(b as u32, 0));
    }
    core.key(&Key::press(keysym::RETURN, 0));
    assert_eq!(core.take_commit(), "world");
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "hello\nworld"
    );
    zh_spy.lock().unwrap().commit_on_enter = false;

    // 5. Partial commit records turn text but does NOT pollute SessionCache; flush_input skips SessionCache.
    core.clear_recent_context();
    zh_spy.lock().unwrap().keep_composing_on_select = true;
    zh_spy.lock().unwrap().base.typed = "kyouhaiitenki".to_owned();
    core.select_candidate(0);
    assert_eq!(core.take_commit(), "今日は");
    assert!(!zh_spy.lock().unwrap().base.typed.is_empty());
    assert_eq!(
        core.recent_context()
            .recency_weight("com.chat.app", "今日は", None),
        0.0
    );
    assert!(core
        .recent_context()
        .matching_entries("com.chat.app", "kyouha", 8, None)
        .is_empty());
    zh_spy.lock().unwrap().keep_composing_on_select = false;
    core.flush_input();
    core.take_commit();
    core.key(&Key::press(keysym::RETURN, 0));
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "今日は"
    );

    // 6. Settings::learning = false revokes scope BEFORE apply_settings() and wipes ALL buffers.
    zh_spy.lock().unwrap().scope_at_apply_settings = "stale".to_owned();
    settings.learning = false;
    core.set_settings(settings.clone());
    assert!(zh_spy.lock().unwrap().scope_at_apply_settings.is_empty());
    assert!(zh_spy.lock().unwrap().seen_scope.is_empty());
    assert!(core.recent_context().is_empty());

    // 7. Edit reconciliation: delete_before / recompose / undo trim pending_turn.
    settings.learning = true;
    core.set_settings(settings);
    core.clear_recent_context();
    core.set_scope("com.chat.app", true);
    zh_spy.lock().unwrap().base.commit = "hello ".to_owned();
    core.key(&Key::press(b' ' as u32, 0));
    core.take_commit();
    zh_spy.lock().unwrap().next_edit = Edit {
        delete_before: 1,
        ..Default::default()
    };
    zh_spy.lock().unwrap().base.commit = ". ".to_owned();
    core.key(&Key::press(b'.' as u32, 0));
    assert_eq!(core.take_edit().delete_before, 1);
    assert_eq!(core.take_commit(), ". ");
    zh_spy.lock().unwrap().next_edit = Edit {
        recompose: true,
        compose_before: 7,
        ..Default::default()
    };
    core.key(&Key::press(keysym::BACK_SPACE, 0));
    assert!(core.take_edit().recompose);
    zh_spy.lock().unwrap().base.commit = "hi! ".to_owned();
    core.key(&Key::press(b' ' as u32, 0));
    core.take_commit();
    zh_spy.lock().unwrap().base.commit = "東京".to_owned();
    core.key(&Key::press(b' ' as u32, 0));
    core.take_commit();
    assert!(core.undo());
    assert_eq!(core.take_edit().delete_before, 2);
    core.key(&Key::press(keysym::RETURN, 0));
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "hi!"
    );

    // 8. Chinese partial-pick locked-prefix commit does NOT pair remaining segment reading with full text.
    core.clear_recent_context();
    zh_spy.lock().unwrap().locked_prefix_preedit = true;
    zh_spy.lock().unwrap().base.typed = "maogoujiya".to_owned();
    core.select_candidate(0);
    assert_eq!(core.take_commit(), "猫狗鸡鸭");
    assert!(
        core.recent_context()
            .recency_weight("com.chat.app", "猫狗鸡鸭", Some(Lang::Chinese))
            > 0.0
    );
    assert!(core
        .recent_context()
        .matching_entries("com.chat.app", "jiya", 8, Some(Lang::Chinese))
        .is_empty());
    zh_spy.lock().unwrap().locked_prefix_preedit = false;

    // 9. forget_app(app) also wipes active scope when app == app_ even if scope != app.
    core.focus_app("win.app", false);
    core.set_scope("pid:4242", true);
    zh_spy.lock().unwrap().base.commit = "私密".to_owned();
    core.key(&Key::press(b' ' as u32, 0));
    core.take_commit();
    core.key(&Key::press(keysym::RETURN, 0));
    assert_eq!(
        core.recent_context()
            .recent_text("pid:4242", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "私密"
    );
    core.forget_app("win.app");
    assert!(core.active_scope().is_empty());
    assert!(core
        .recent_context()
        .recent_text("pid:4242", RecentContext::MAX_TURN_BYTES_PER_SCOPE)
        .is_empty());

    // 10. Core::forget() wipes all buffers and calls Engine::forget().
    core.clear_recent_context();
    core.set_scope("com.chat.app", true);
    assert_eq!(zh_spy.lock().unwrap().seen_scope, "com.chat.app");
    zh_spy.lock().unwrap().base.commit = "量子计算".to_owned();
    core.key(&Key::press(b' ' as u32, 0));
    core.take_commit();
    core.key(&Key::press(keysym::RETURN, 0));
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "量子计算"
    );

    core.forget();
    assert!(zh_spy.lock().unwrap().forgot);
    assert!(core.recent_context().is_empty());
}

#[test]
fn core_and_recent_context_are_send() {
    fn assert_send<T: Send>() {}
    fn assert_sync<T: Sync>() {}
    assert_send::<Core>();
    assert_send::<RecentContext>();
    assert_sync::<RecentContext>();
}

#[test]
fn keycap_colors_char_sym_and_compose_context() {
    assert_eq!(keycap::base("en"), 0x8464d2);
    assert_eq!(keycap::base("zh"), 0xda5f7e);
    assert_eq!(keycap::base("zh-caps"), 0xda5f7e);
    assert_eq!(keycap::base("hira"), 0xe98b1a);
    assert_eq!(keycap::base("ja-a"), 0xe98b1a);
    assert_eq!(keycap::base("zh-wait"), 0xa09690);
    assert_eq!(keycap::base("hira-off"), 0xa09690);
    assert_eq!(keycap::base("other"), 0x5b331c);

    assert_eq!(char_sym('a'), 0x61);
    assert_eq!(char_sym('中'), 0x1000000 + ('中' as u32));

    assert_eq!(RecentContext::utf8_tail("你好世界", 6), "世界");
    assert_eq!(RecentContext::utf8_tail("你好世界", 5), "界");
    assert_eq!(
        RecentContext::compose_context("今天", "明天", 64),
        "今天\n明天"
    );
    assert_eq!(RecentContext::compose_context("今天", "", 64), "今天\n");
    assert_eq!(
        RecentContext::compose_context("今天", "今天很好", 64),
        "今天很好"
    );
}

#[test]
fn compose_context_deduplicates_partial_suffix_prefix_overlaps() {
    // Trailing turn matches prefix of live or equals live.
    assert_eq!(
        RecentContext::compose_context("今天去北京\n明天开会", "明天开会讨论项目", 64),
        "今天去北京\n明天开会讨论项目"
    );
    assert_eq!(
        RecentContext::compose_context("今天去北京\n明天开会", "明天开会", 64),
        "今天去北京\n明天开会"
    );
    // Multiple trailing turns overlap with live.
    assert_eq!(
        RecentContext::compose_context("line1\nline2\nline3", "line2\nline3 more", 64),
        "line1\nline2\nline3 more"
    );
    // Mid-turn suffix of recent matches prefix of live (CJK & ASCII).
    assert_eq!(
        RecentContext::compose_context("今天去北京\n明天开会讨论项目", "讨论项目进度", 64),
        "今天去北京\n明天开会讨论项目进度"
    );
    assert_eq!(
        RecentContext::compose_context("turn1\nhello world", "world is big", 64),
        "turn1\nhello world is big"
    );
    assert_eq!(
        RecentContext::compose_context("turn1\nfoo bar", "bar baz", 64),
        "turn1\nfoo bar baz"
    );
    // Accidental 1-char or mid-word boundary overlaps are NOT merged.
    assert_eq!(
        RecentContext::compose_context("hello", "ok", 64),
        "hello\nok"
    );
    assert_eq!(
        RecentContext::compose_context("I see", "every day", 64),
        "I see\nevery day"
    );
    assert_eq!(
        RecentContext::compose_context("今天去", "去公园", 64),
        "今天去\n去公园"
    );
    assert_eq!(
        RecentContext::compose_context("I like the", "there is", 64),
        "I like the\nthere is"
    );
    assert_eq!(
        RecentContext::compose_context("turn1\na", "apple", 64),
        "turn1\na\napple"
    );
    assert_eq!(
        RecentContext::compose_context("waiting", "tingle", 64),
        "waiting\ntingle"
    );
    assert_eq!(
        RecentContext::compose_context("testing", "ting", 64),
        "testing\nting"
    );
    assert_eq!(
        RecentContext::compose_context("previous\nhe", "hello", 64),
        "previous\nhe\nhello"
    );
    assert_eq!(
        RecentContext::compose_context("previous\nhe", "he", 64),
        "previous\nhe"
    );
    assert_eq!(
        RecentContext::compose_context("previous\nhe", "he said", 64),
        "previous\nhe said"
    );
    assert_eq!(
        RecentContext::compose_context("wait...", "...what", 64),
        "wait...\n...what"
    );
    // Exact UTF-8 byte capping after deduplication (both live >= max_bytes and overlap > 0 branch).
    assert_eq!(
        RecentContext::compose_context("今天去北京\n明天开会", "明天开会讨论项目", 29),
        "京\n明天开会讨论项目"
    );
    assert_eq!(
        RecentContext::compose_context("今天去北京\n明天开会", "明天开会讨论项目", 18),
        "开会讨论项目"
    );
    assert_eq!(
        RecentContext::compose_context("今天去北京\n明天开会", "明天开会讨论项目", 17),
        "会讨论项目"
    );
}

#[derive(Default)]
struct ContextSpyState {
    commit: String,
    before: String,
    after: String,
    selection: bool,
    latin: bool,
    learning: bool,
    forgot: usize,
    reloaded: usize,
    set_context_calls: usize,
    sync_context_calls: usize,
    digit_sep_resets: usize,
    field: Field,
    clear_wipes_context: bool,
    reopen_on_set_context: bool,
    accumulate_keys_to_before: bool,
    pending_edit: Edit,
}

struct ContextSpyEngine {
    state: Arc<Mutex<ContextSpyState>>,
}

impl Engine for ContextSpyEngine {
    fn key(&mut self, k: &Key) -> bool {
        if k.release {
            return false;
        }
        let mut s = self.state.lock().unwrap();
        if s.accumulate_keys_to_before && (0x20..0x7f).contains(&k.sym) {
            s.before.push(k.sym as u8 as char);
        }
        k.sym == b' ' as u32 && !s.commit.is_empty()
    }

    fn take_commit(&mut self) -> String {
        std::mem::take(&mut self.state.lock().unwrap().commit)
    }

    fn preedit(&mut self) -> Preedit {
        Preedit::default()
    }

    fn composing(&mut self) -> bool {
        false
    }

    fn flush(&mut self) {}

    fn clear(&mut self) {
        let mut s = self.state.lock().unwrap();
        if s.clear_wipes_context {
            s.before.clear();
            s.after.clear();
            s.selection = false;
        }
    }

    fn page_size(&mut self) -> i32 {
        6
    }

    fn candidate_at(&mut self, _i: i32) -> Option<Candidate> {
        None
    }

    fn highlighted(&mut self) -> i32 {
        -1
    }

    fn select_at(&mut self, _i: i32) {}
    fn highlight_at(&mut self, _i: i32) {}
    fn latin(&mut self) -> bool {
        self.state.lock().unwrap().latin
    }
    fn set_latin(&mut self, on: bool) {
        self.state.lock().unwrap().latin = on;
    }
    fn alternate(&mut self) -> bool {
        false
    }
    fn set_alternate(&mut self, _on: bool) {}

    fn reset_digit_separator(&mut self) {
        self.state.lock().unwrap().digit_sep_resets += 1;
    }

    fn set_field(&mut self, field: Field) {
        let mut s = self.state.lock().unwrap();
        s.field = field;
        if field == Field::Password {
            s.before.clear();
            s.after.clear();
            s.selection = false;
        }
    }

    fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        let mut s = self.state.lock().unwrap();
        s.set_context_calls += 1;
        if s.field == Field::Password {
            s.before.clear();
            s.after.clear();
            s.selection = false;
        } else {
            s.before = before.to_owned();
            s.after = after.to_owned();
            s.selection = selection;
            if s.reopen_on_set_context && !selection && !before.is_empty() {
                s.pending_edit = Edit {
                    recompose: true,
                    compose_before: before.chars().count() as i32,
                    ..Default::default()
                };
            }
        }
    }

    fn sync_context(&mut self, before: &str, after: &str, selection: bool) {
        let mut s = self.state.lock().unwrap();
        s.sync_context_calls += 1;
        if s.field == Field::Password {
            s.before.clear();
            s.after.clear();
            s.selection = false;
        } else {
            s.before = before.to_owned();
            s.after = after.to_owned();
            s.selection = selection;
        }
    }

    fn take_edit(&mut self) -> Edit {
        std::mem::take(&mut self.state.lock().unwrap().pending_edit)
    }

    fn apply_settings(&mut self, _settings: &Settings, learning: bool) {
        self.state.lock().unwrap().learning = learning;
    }

    fn forget(&mut self) {
        let mut s = self.state.lock().unwrap();
        s.forgot += 1;
        s.before.clear();
        s.after.clear();
        s.selection = false;
    }

    fn reload(&mut self) {
        self.state.lock().unwrap().reloaded += 1;
    }
}

#[test]
fn set_context_opt_controls_pending_turn_flush_and_clear_pending_turn() {
    let spies: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<ContextSpyState>>>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let spies_clone = Arc::clone(&spies);
    let now = Arc::new(Mutex::new(TimePoint::from_secs(3000)));
    let now_clone = Arc::clone(&now);
    let settings = Settings {
        languages: vec![Lang::Chinese, Lang::Japanese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| {
            if l == Lang::English {
                return None;
            }
            let st = Arc::new(Mutex::new(ContextSpyState::default()));
            spies_clone.lock().unwrap().insert(l, Arc::clone(&st));
            Some(Box::new(ContextSpyEngine { state: st }))
        }),
        settings,
        Arc::new(move || *now_clone.lock().unwrap()),
    );

    core.set_scope("com.chat.app", true);
    assert!(core.engine(Lang::Chinese).is_some());
    let zh = Arc::clone(&spies.lock().unwrap()[&Lang::Chinese]);

    // Seed pending_turn via commit and set a non-empty live context.
    core.set_context("前文", "", false);
    zh.lock().unwrap().commit = "你好".to_owned();
    assert!(core.key(&Key::press(b' ' as u32, 0)));
    assert_eq!(core.take_commit(), "你好");

    // Non-flushing empty set_context clears live context without flushing pending_turn.
    core.set_context_opt("", "", false, false);
    assert_eq!(zh.lock().unwrap().before, "");
    assert!(core
        .recent_context()
        .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE)
        .is_empty());

    // Subsequent commit still joins the same pending_turn.
    zh.lock().unwrap().commit = "世界".to_owned();
    assert!(core.key(&Key::press(b' ' as u32, 0)));
    assert_eq!(core.take_commit(), "世界");

    // Flushing empty set_context records the turn once; repeating it does not double-flush.
    core.set_context_opt("", "", false, true);
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "你好世界"
    );
    core.set_context_opt("", "", false, true);
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "你好世界"
    );

    // clear_pending_turn discards pending text without recording it on subsequent flush.
    zh.lock().unwrap().commit = "临时草稿".to_owned();
    assert!(core.key(&Key::press(b' ' as u32, 0)));
    core.take_commit();
    core.clear_pending_turn();
    core.set_context("", "", false);
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "你好世界"
    );
}

#[test]
fn language_switch_syncs_stale_context_lazily_without_waking_inactive_engines() {
    let spies: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<ContextSpyState>>>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let spies_clone = Arc::clone(&spies);
    let now = Arc::new(Mutex::new(TimePoint::from_secs(4000)));
    let now_clone = Arc::clone(&now);
    let settings = Settings {
        languages: vec![Lang::Chinese, Lang::Japanese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| {
            if l == Lang::English {
                return None;
            }
            let st = Arc::new(Mutex::new(ContextSpyState::default()));
            spies_clone.lock().unwrap().insert(l, Arc::clone(&st));
            Some(Box::new(ContextSpyEngine { state: st }))
        }),
        settings,
        Arc::new(move || *now_clone.lock().unwrap()),
    );

    // 1. Set context in Chinese, then switch to unloaded Japanese -> MUST NOT cold-start Japanese.
    core.set_context("旧上下文", "后文", false);
    let zh = Arc::clone(&spies.lock().unwrap()[&Lang::Chinese]);
    assert_eq!(zh.lock().unwrap().before, "旧上下文");
    assert_eq!(zh.lock().unwrap().set_context_calls, 1);

    core.select_language(Lang::Japanese);
    assert!(
        !spies.lock().unwrap().contains_key(&Lang::Japanese),
        "switch_to must not cold-start unloaded engines"
    );
    // Starting Japanese on demand receives cached context via sync_context (not set_context).
    let _ = core.candidates(1);
    let ja = Arc::clone(&spies.lock().unwrap()[&Lang::Japanese]);
    assert_eq!(ja.lock().unwrap().before, "旧上下文");
    assert_eq!(ja.lock().unwrap().after, "后文");
    assert_eq!(ja.lock().unwrap().sync_context_calls, 1);
    assert_eq!(ja.lock().unwrap().set_context_calls, 0);

    // 2. Clear field while in Japanese -> Chinese is NOT woken up while inactive.
    core.set_context_opt("", "", false, false);
    assert_eq!(ja.lock().unwrap().before, "");
    assert_eq!(ja.lock().unwrap().set_context_calls, 1);
    assert_eq!(zh.lock().unwrap().set_context_calls, 1);
    assert_eq!(zh.lock().unwrap().sync_context_calls, 0);

    // 3. Switch back to Chinese without a new set_context -> stale pre-clear context is synced to "".
    core.select_language(Lang::Chinese);
    assert_eq!(zh.lock().unwrap().before, "");
    assert_eq!(zh.lock().unwrap().after, "");
    assert_eq!(zh.lock().unwrap().sync_context_calls, 1);

    // 4. Context edited while in English (no engine on PC) is synced when switching back to Chinese/Japanese.
    core.set_context("中文前文", "", false);
    assert_eq!(zh.lock().unwrap().before, "中文前文");
    core.select_language(Lang::English);
    core.set_context("edited in en", "tail", true);
    let zh_sync_before = zh.lock().unwrap().sync_context_calls;
    let ja_sync_before = ja.lock().unwrap().sync_context_calls;
    core.select_language(Lang::Chinese);
    assert_eq!(zh.lock().unwrap().before, "edited in en");
    assert_eq!(zh.lock().unwrap().after, "tail");
    assert!(zh.lock().unwrap().selection);
    assert_eq!(zh.lock().unwrap().sync_context_calls, zh_sync_before + 1);
    assert_eq!(ja.lock().unwrap().sync_context_calls, ja_sync_before);

    core.select_language(Lang::Japanese);
    assert_eq!(ja.lock().unwrap().before, "edited in en");
    assert_eq!(ja.lock().unwrap().after, "tail");
    assert!(ja.lock().unwrap().selection);
    assert_eq!(ja.lock().unwrap().sync_context_calls, ja_sync_before + 1);

    // 5. Password field and forget() never leak cached text across language switches (including unloaded engines).
    core.set_field(Field::Password, false);
    core.set_context("hunter2", "pw_tail", true);
    core.select_language(Lang::Chinese);
    assert!(zh.lock().unwrap().before.is_empty());
    assert!(zh.lock().unwrap().after.is_empty());
    assert!(!zh.lock().unwrap().selection);

    core.set_field(Field::Text, true);
    core.set_context("敏感文本", "", false);
    core.forget();
    core.select_language(Lang::Japanese);
    assert!(ja.lock().unwrap().before.is_empty());

    // 6. Unloaded engine selected before set_field(Password) never cold-starts under Field::Text
    //    and receives empty context once started after set_field(Password).
    core.stop(Lang::Japanese);
    spies.lock().unwrap().remove(&Lang::Japanese);
    core.select_language(Lang::Chinese);
    core.set_context("before password", "", false);
    core.select_language(Lang::Japanese);
    assert!(!spies.lock().unwrap().contains_key(&Lang::Japanese));
    core.set_field(Field::Password, false);
    let _ = core.candidates(1);
    let ja_pw = Arc::clone(&spies.lock().unwrap()[&Lang::Japanese]);
    assert_eq!(ja_pw.lock().unwrap().field, Field::Password);
    assert!(ja_pw.lock().unwrap().before.is_empty());
}

#[test]
fn set_scope_invalidates_cached_context_across_apps_while_preserving_rebind() {
    let spies: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<ContextSpyState>>>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let spies_clone = Arc::clone(&spies);
    let settings = Settings {
        languages: vec![Lang::Chinese, Lang::Japanese],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| {
            let st = Arc::new(Mutex::new(ContextSpyState::default()));
            spies_clone.lock().unwrap().insert(l, Arc::clone(&st));
            Some(Box::new(ContextSpyEngine { state: st }))
        }),
        settings,
        Arc::new(|| TimePoint::from_secs(5000)),
    );

    // Initial scope establishment on a fresh Core (no prior scope or live context) must NOT emit
    // a spurious set_context/sync_context call to an already-loaded engine.
    assert!(core.engine(Lang::Chinese).is_some());
    let zh = Arc::clone(&spies.lock().unwrap()[&Lang::Chinese]);
    core.set_scope("win-pid:100", true);
    assert_eq!(zh.lock().unwrap().set_context_calls, 0);
    assert_eq!(zh.lock().unwrap().sync_context_calls, 0);

    // Windows-style PID scope change (without focus_app) must clear the currently active engine
    // immediately AND never replay App A's context into App B on language switch.
    core.set_context("App A secret", "", false);
    assert_eq!(zh.lock().unwrap().before, "App A secret");
    core.select_language(Lang::Japanese);
    let _ = core.candidates(1);
    let ja = Arc::clone(&spies.lock().unwrap()[&Lang::Japanese]);
    assert_eq!(ja.lock().unwrap().before, "App A secret");
    core.select_language(Lang::Chinese);
    core.set_context("App A newer", "", false);
    assert_eq!(zh.lock().unwrap().before, "App A newer");

    // Another PID takes over via set_scope() alone: active Chinese engine clears immediately
    // WITHOUT switching languages, and switching to Japanese also clears Japanese.
    core.set_scope("win-pid:200", true);
    assert!(
        zh.lock().unwrap().before.is_empty(),
        "active engine retained prior PID context after set_scope: {:?}",
        zh.lock().unwrap().before
    );
    core.select_language(Lang::Japanese);
    assert!(
        ja.lock().unwrap().before.is_empty(),
        "prior PID context leaked across set_scope boundary: {:?}",
        ja.lock().unwrap().before
    );

    // Revoking scope to unnamed ("") also clears active engine immediately and invalidates cached context.
    core.set_context("App B text", "", false);
    assert_eq!(ja.lock().unwrap().before, "App B text");
    core.set_scope("", false);
    assert!(ja.lock().unwrap().before.is_empty());
    core.select_language(Lang::Chinese);
    assert!(zh.lock().unwrap().before.is_empty());

    // Wayland-style late app_id settlement via rebind_app() + set_scope() keeps same-field context.
    core.focus_app("wayland-unknown", false);
    core.set_context("same field live", "", false);
    core.rebind_app("org.gnome.TextEditor");
    core.set_scope("org.gnome.TextEditor", true);
    assert_eq!(zh.lock().unwrap().before, "same field live");
    core.select_language(Lang::Japanese);
    assert_eq!(ja.lock().unwrap().before, "same field live");

    // Wayland-style SettleSameScope (focus_app settled app_id, context arrives before set_scope) also keeps context.
    core.focus_app("org.kde.kate", false);
    core.set_context("kate field live", "", false);
    core.set_scope("org.kde.kate", true);
    assert_eq!(zh.lock().unwrap().before, "kate field live");
    core.select_language(Lang::Japanese);
    assert_eq!(ja.lock().unwrap().before, "kate field live");
}

#[test]
fn focus_out_invalidates_cached_context_while_clear_preserves_same_field_switch() {
    let spies: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<ContextSpyState>>>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let spies_clone = Arc::clone(&spies);
    let settings = Settings {
        languages: vec![Lang::Chinese, Lang::Japanese],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| {
            let st = Arc::new(Mutex::new(ContextSpyState {
                clear_wipes_context: true,
                ..Default::default()
            }));
            spies_clone.lock().unwrap().insert(l, Arc::clone(&st));
            Some(Box::new(ContextSpyEngine { state: st }))
        }),
        settings,
        Arc::new(|| TimePoint::from_secs(5500)),
    );

    // 1. Same-app Field 1 -> focus_out() -> Field 2 language switch must NOT leak Field 1 text.
    core.focus_app("com.notes.app", false);
    core.set_scope("com.notes.app", true);
    core.set_context("field 1 secret", "", false);
    core.select_language(Lang::Japanese);
    let _ = core.candidates(1);
    let ja = Arc::clone(&spies.lock().unwrap()[&Lang::Japanese]);
    assert_eq!(ja.lock().unwrap().before, "field 1 secret");
    core.select_language(Lang::Chinese);
    core.set_context("field 1 updated", "", false);

    core.focus_out();
    core.select_language(Lang::Japanese);
    assert!(
        ja.lock().unwrap().before.is_empty(),
        "Field 1 context leaked across focus_out into Field 2: {:?}",
        ja.lock().unwrap().before
    );

    // 2. Unscoped App A (scope == "") -> focus_out() -> set_scope("", false) -> App B switch must NOT leak.
    core.set_scope("", false);
    core.set_context("unscoped app A", "", false);
    core.focus_out();
    core.set_scope("", false);
    core.select_language(Lang::Chinese);
    let zh = Arc::clone(&spies.lock().unwrap()[&Lang::Chinese]);
    assert!(
        zh.lock().unwrap().before.is_empty(),
        "unscoped App A context leaked across focus_out: {:?}",
        zh.lock().unwrap().before
    );

    // 3. Windows-style Op::Language (`core.clear(); core.select_language(lang);`) within the same
    //    field still preserves live context across the switch and restores it on round-trip.
    core.set_context("same field before switch", "", false);
    core.clear();
    assert!(zh.lock().unwrap().before.is_empty());
    core.select_language(Lang::Japanese);
    assert_eq!(ja.lock().unwrap().before, "same field before switch");
    core.select_language(Lang::Chinese);
    assert_eq!(zh.lock().unwrap().before, "same field before switch");
}

#[test]
fn switch_round_trip_restores_context_after_clear_and_never_emits_reopen_edit() {
    let spies: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<ContextSpyState>>>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let spies_clone = Arc::clone(&spies);
    let settings = Settings {
        languages: vec![Lang::Wubi, Lang::Japanese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| {
            let st = Arc::new(Mutex::new(ContextSpyState {
                clear_wipes_context: l == Lang::Wubi,
                reopen_on_set_context: l == Lang::English,
                ..Default::default()
            }));
            spies_clone.lock().unwrap().insert(l, Arc::clone(&st));
            Some(Box::new(ContextSpyEngine { state: st }))
        }),
        settings,
        Arc::new(|| TimePoint::from_secs(6000)),
    );

    // 1. Wubi round-trip with commit: set_context("prefix ") -> commit "世界" -> Japanese -> Wubi
    //    without intervening set_context restores "prefix 世界" (not outdated "prefix ").
    core.set_context("prefix ", "", false);
    let wb = Arc::clone(&spies.lock().unwrap()[&Lang::Wubi]);
    assert_eq!(wb.lock().unwrap().before, "prefix ");
    wb.lock().unwrap().commit = "世界".to_owned();
    assert!(core.key(&Key::press(b' ' as u32, 0)));
    assert_eq!(core.take_commit(), "世界");

    core.select_language(Lang::Japanese);
    // Outgoing Wubi's clear() erased its context_before, and Japanese is not cold-started until used.
    assert!(wb.lock().unwrap().before.is_empty());
    assert!(!spies.lock().unwrap().contains_key(&Lang::Japanese));
    let _ = core.candidates(1);
    let ja = Arc::clone(&spies.lock().unwrap()[&Lang::Japanese]);
    assert_eq!(ja.lock().unwrap().before, "prefix 世界");

    // Switching back to Wubi without another host set_context restores "prefix 世界".
    core.select_language(Lang::Wubi);
    assert_eq!(wb.lock().unwrap().before, "prefix 世界");

    // 2. Switching to English uses sync_context on demand (no cold-start, no reopen edit,
    //    pending_turn untouched), while explicit host set_context still calls set_context and emits reopen edit.
    core.set_scope("com.chat.app", true);
    wb.lock().unwrap().commit = "hello".to_owned();
    assert!(core.key(&Key::press(b' ' as u32, 0)));
    assert_eq!(core.take_commit(), "hello");
    core.set_context("hello", "", false);

    core.select_language(Lang::English);
    assert!(!spies.lock().unwrap().contains_key(&Lang::English));
    let _ = core.candidates(1);
    let en = Arc::clone(&spies.lock().unwrap()[&Lang::English]);
    assert_eq!(en.lock().unwrap().before, "hello");
    assert_eq!(en.lock().unwrap().sync_context_calls, 1);
    assert_eq!(en.lock().unwrap().set_context_calls, 0);
    assert!(core.take_edit().is_empty());

    // Flushing pending_turn proves switching did not strip characters from pending_turn.
    core.set_context("", "", false);
    assert_eq!(
        core.recent_context()
            .recent_text("com.chat.app", RecentContext::MAX_TURN_BYTES_PER_SCOPE),
        "hello"
    );

    // Explicit host set_context on English still triggers reopen and delivers the Edit.
    core.set_context("hello", "", false);
    let edit = core.take_edit();
    assert!(edit.recompose);
    assert_eq!(edit.compose_before, 5);
}

#[test]
fn engineless_passthrough_typing_updates_cached_context_for_switch_back() {
    let spies: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<ContextSpyState>>>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let spies_clone = Arc::clone(&spies);
    let settings = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| {
            if l == Lang::English {
                return None;
            }
            let st = Arc::new(Mutex::new(ContextSpyState::default()));
            spies_clone.lock().unwrap().insert(l, Arc::clone(&st));
            Some(Box::new(ContextSpyEngine { state: st }))
        }),
        settings,
        Arc::new(|| TimePoint::from_secs(7000)),
    );

    core.set_context("前文 ", "", false);
    let zh = Arc::clone(&spies.lock().unwrap()[&Lang::Chinese]);
    assert_eq!(zh.lock().unwrap().before, "前文 ");

    // Switch to engine-less English, type ASCII + BackSpace, and switch back to Chinese.
    core.select_language(Lang::English);
    assert!(core.running(Lang::English).is_none());
    assert!(!core.key(&Key::press(b'a' as u32, 0)));
    assert!(!core.key(&Key::press(b'b' as u32, 0)));
    assert!(!core.key(&Key::press(keysym::BACK_SPACE, 0)));
    assert!(!core.key(&Key::press(b'c' as u32, 0)));
    assert!(core.running(Lang::English).is_none());

    core.select_language(Lang::Chinese);
    assert_eq!(zh.lock().unwrap().before, "前文 ac");
    assert!(!zh.lock().unwrap().selection);

    // Password fields must never record pass-through ASCII into cached context.
    core.set_field(Field::Password, false);
    core.select_language(Lang::English);
    assert!(!core.key(&Key::press(b'x' as u32, 0)));
    core.select_language(Lang::Chinese);
    assert!(zh.lock().unwrap().before.is_empty());
}

#[test]
fn unconsumed_backspace_with_selection_clears_selection_without_popping_context_before() {
    let spies: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<ContextSpyState>>>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let spies_clone = Arc::clone(&spies);
    let settings = Settings {
        languages: vec![Lang::Chinese, Lang::Japanese],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| {
            let st = Arc::new(Mutex::new(ContextSpyState::default()));
            spies_clone.lock().unwrap().insert(l, Arc::clone(&st));
            Some(Box::new(ContextSpyEngine { state: st }))
        }),
        settings,
        Arc::new(|| TimePoint::from_secs(7500)),
    );

    core.set_context("prefix", "after", true);
    // Unconsumed plain BackSpace deletes the active selection, preserving "prefix".
    assert!(!core.key(&Key::press(keysym::BACK_SPACE, 0)));

    core.select_language(Lang::Japanese);
    let _ = core.candidates(1);
    let ja = Arc::clone(&spies.lock().unwrap()[&Lang::Japanese]);
    assert_eq!(ja.lock().unwrap().before, "prefix");
    assert_eq!(ja.lock().unwrap().after, "after");
    assert!(!ja.lock().unwrap().selection);

    // A second BackSpace (now with selection == false) trims one char from "prefix".
    assert!(!core.key(&Key::press(keysym::BACK_SPACE, 0)));
    core.select_language(Lang::Chinese);
    let zh = Arc::clone(&spies.lock().unwrap()[&Lang::Chinese]);
    assert_eq!(zh.lock().unwrap().before, "prefi");
    assert_eq!(zh.lock().unwrap().after, "after");
    assert!(!zh.lock().unwrap().selection);
}

#[test]
fn set_field_password_clamps_learning_even_when_caller_passes_true() {
    let mut h = CoreHarness::new();
    h.core.select_language(Lang::Chinese);
    h.core.key(&Key::press(b'a' as u32, 0));

    // Even if a buggy host passes learning = true with Field::Password, Core clamps learning off.
    h.core.set_field(Field::Password, true);
    assert_eq!(h.core.field(), Field::Password);
    assert!(!h.core.field_learning());
    assert_eq!(
        h.engine_state(Lang::Chinese).lock().unwrap().field,
        Field::Password
    );
    assert!(!h.engine_state(Lang::Chinese).lock().unwrap().learning);

    // Lazily instantiated engines and subsequent set_settings() stay clamped while in Password.
    h.core.select_language(Lang::Japanese);
    h.core.key(&Key::press(b'a' as u32, 0));
    assert_eq!(
        h.engine_state(Lang::Japanese).lock().unwrap().field,
        Field::Password
    );
    assert!(!h.engine_state(Lang::Japanese).lock().unwrap().learning);

    h.core.set_settings(Settings {
        learning: true,
        ..Settings::default()
    });
    assert!(!h.engine_state(Lang::Chinese).lock().unwrap().learning);
    assert!(!h.engine_state(Lang::Japanese).lock().unwrap().learning);

    // Leaving Password restores learning in Field::Text.
    h.core.set_field(Field::Text, true);
    assert!(h.core.field_learning());
    assert!(h.engine_state(Lang::Chinese).lock().unwrap().learning);
    assert!(h.engine_state(Lang::Japanese).lock().unwrap().learning);
}

#[test]
fn non_text_fields_isolate_cached_context_and_skip_passthrough_tracking() {
    for non_text in [Field::Plain, Field::Number, Field::Phone] {
        let spies: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<ContextSpyState>>>>> =
            Arc::new(Mutex::new(BTreeMap::new()));
        let spies_clone = Arc::clone(&spies);
        let settings = Settings {
            languages: vec![Lang::Chinese, Lang::Japanese, Lang::English],
            ..Settings::default()
        };
        let mut core = Core::new(
            Box::new(move |l| {
                if l == Lang::English {
                    return None;
                }
                let st = Arc::new(Mutex::new(ContextSpyState {
                    accumulate_keys_to_before: true,
                    ..Default::default()
                }));
                spies_clone.lock().unwrap().insert(l, Arc::clone(&st));
                Some(Box::new(ContextSpyEngine { state: st }))
            }),
            settings,
            Arc::new(|| TimePoint::from_secs(8000)),
        );

        core.set_scope("com.bank.app", true);
        core.set_context("prior text", "tail", false);
        let zh = Arc::clone(&spies.lock().unwrap()[&Lang::Chinese]);
        assert_eq!(zh.lock().unwrap().before, "prior text");

        // (a) Entering Plain/Number/Phone immediately clears the already-running active engine's
        //     internal context without requiring a language switch or set_context() call.
        core.set_field(non_text, true);
        assert!(zh.lock().unwrap().before.is_empty(), "field={non_text:?}");
        assert!(zh.lock().unwrap().after.is_empty(), "field={non_text:?}");
        assert!(!zh.lock().unwrap().selection, "field={non_text:?}");

        // Explicit set_context() in Plain/Number/Phone also blanks (before, after, selection).
        core.set_context("4111-secret-token", "after", true);
        assert!(zh.lock().unwrap().before.is_empty(), "field={non_text:?}");
        assert!(zh.lock().unwrap().after.is_empty(), "field={non_text:?}");
        assert!(!zh.lock().unwrap().selection, "field={non_text:?}");

        // Keys typed in Plain/Number/Phone may accumulate inside a running engine (simulated here
        // via accumulate_keys_to_before), and engine-less pass-through keys must not populate cache.
        for b in b"9876" {
            assert!(!core.key(&Key::press(*b as u32, 0)));
        }
        assert_eq!(zh.lock().unwrap().before, "9876");

        core.select_language(Lang::English);
        for b in b"1234" {
            assert!(!core.key(&Key::press(*b as u32, 0)));
        }
        assert!(!core.key(&Key::press(keysym::BACK_SPACE, 0)));

        // (b) Returning from Plain/Number/Phone to Field::Text clears non-text keystrokes
        //     accumulated inside running engines immediately before restoring Text.
        core.set_field(Field::Text, true);
        assert!(zh.lock().unwrap().before.is_empty(), "field={non_text:?}");
        assert!(zh.lock().unwrap().after.is_empty(), "field={non_text:?}");
        assert!(!zh.lock().unwrap().selection, "field={non_text:?}");

        core.select_language(Lang::Chinese);
        assert!(zh.lock().unwrap().before.is_empty(), "field={non_text:?}");
        assert!(zh.lock().unwrap().after.is_empty(), "field={non_text:?}");
        assert!(!zh.lock().unwrap().selection, "field={non_text:?}");

        core.select_language(Lang::Japanese);
        let _ = core.candidates(1);
        let ja = Arc::clone(&spies.lock().unwrap()[&Lang::Japanese]);
        assert!(ja.lock().unwrap().before.is_empty(), "field={non_text:?}");
        assert!(ja.lock().unwrap().after.is_empty(), "field={non_text:?}");
        assert!(!ja.lock().unwrap().selection, "field={non_text:?}");
        assert!(core.recent_context().is_empty(), "field={non_text:?}");

        // Transitioning from Text (with cached context) -> non-text clears both active and inactive
        // running engines immediately.
        core.select_language(Lang::Chinese);
        core.set_context("normal text", "", false);
        assert_eq!(zh.lock().unwrap().before, "normal text");
        core.set_field(non_text, true);
        assert!(zh.lock().unwrap().before.is_empty(), "field={non_text:?}");
        assert!(ja.lock().unwrap().before.is_empty(), "field={non_text:?}");
    }
}

#[test]
fn forget_clears_running_engines_invokes_unstarted_hook_and_reloads_wubi() {
    let factory_calls: Arc<Mutex<BTreeMap<Lang, usize>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let forgot_counts: Arc<Mutex<BTreeMap<Lang, usize>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let reload_counts: Arc<Mutex<BTreeMap<Lang, usize>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let fac = Arc::clone(&factory_calls);
    let fc = Arc::clone(&forgot_counts);
    let rc = Arc::clone(&reload_counts);
    let ev = Arc::clone(&events);

    struct ForgetSpyEngine {
        lang: Lang,
        forgot: Arc<Mutex<BTreeMap<Lang, usize>>>,
        reloaded: Arc<Mutex<BTreeMap<Lang, usize>>>,
        events: Arc<Mutex<Vec<String>>>,
    }

    impl Engine for ForgetSpyEngine {
        fn key(&mut self, _k: &Key) -> bool {
            false
        }
        fn take_commit(&mut self) -> String {
            String::new()
        }
        fn preedit(&mut self) -> Preedit {
            Preedit::default()
        }
        fn composing(&mut self) -> bool {
            false
        }
        fn flush(&mut self) {}
        fn clear(&mut self) {}
        fn latin(&mut self) -> bool {
            false
        }
        fn set_latin(&mut self, _on: bool) {}
        fn alternate(&mut self) -> bool {
            false
        }
        fn set_alternate(&mut self, _on: bool) {}
        fn forget(&mut self) {
            *self.forgot.lock().unwrap().entry(self.lang).or_insert(0) += 1;
            self.events
                .lock()
                .unwrap()
                .push(format!("forget:{:?}", self.lang));
        }
        fn reload(&mut self) {
            *self.reloaded.lock().unwrap().entry(self.lang).or_insert(0) += 1;
            self.events
                .lock()
                .unwrap()
                .push(format!("reload:{:?}", self.lang));
        }
    }

    let settings = Settings {
        languages: vec![Lang::Chinese, Lang::Wubi, Lang::Japanese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |lang| {
            *fac.lock().unwrap().entry(lang).or_insert(0) += 1;
            Some(Box::new(ForgetSpyEngine {
                lang,
                forgot: Arc::clone(&fc),
                reloaded: Arc::clone(&rc),
                events: Arc::clone(&ev),
            }))
        }),
        settings,
        Arc::new(|| TimePoint::from_secs(8500)),
    );

    let hook_langs: Arc<Mutex<Vec<Lang>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let hl = Arc::clone(&hook_langs);
        let ev_hook = Arc::clone(&events);
        core.set_forget_unstarted(move |lang| {
            hl.lock().unwrap().push(lang);
            ev_hook.lock().unwrap().push(format!("unstarted:{lang:?}"));
        });
    }

    // Start only Chinese; leave English, Japanese, and Wubi unstarted.
    assert!(core.engine(Lang::Chinese).is_some());
    assert!(core.running(Lang::English).is_none());
    assert!(core.running(Lang::Japanese).is_none());
    assert!(core.running(Lang::Wubi).is_none());
    factory_calls.lock().unwrap().clear();

    core.forget();

    // Unstarted engines must NOT be instantiated via factory; forget_unstarted handles them.
    assert!(factory_calls.lock().unwrap().is_empty());
    assert_eq!(
        forgot_counts
            .lock()
            .unwrap()
            .get(&Lang::Chinese)
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(
        *hook_langs.lock().unwrap(),
        vec![Lang::English, Lang::Japanese, Lang::Wubi]
    );
    assert!(core.running(Lang::Chinese).is_some());
    assert!(core.running(Lang::English).is_none());
    assert!(core.running(Lang::Japanese).is_none());
    assert!(core.running(Lang::Wubi).is_none());

    // When Wubi is running and Chinese is stopped, forget() must NOT instantiate Chinese via
    // factory, must invoke forget_unstarted(Chinese) BEFORE reloading Wubi, and must forget + reload Wubi.
    core.stop(Lang::Chinese);
    assert!(core.engine(Lang::Wubi).is_some());
    factory_calls.lock().unwrap().clear();
    forgot_counts.lock().unwrap().clear();
    reload_counts.lock().unwrap().clear();
    hook_langs.lock().unwrap().clear();
    events.lock().unwrap().clear();

    core.forget();
    assert!(factory_calls.lock().unwrap().is_empty());
    assert_eq!(
        *hook_langs.lock().unwrap(),
        vec![Lang::English, Lang::Chinese, Lang::Japanese]
    );
    assert_eq!(
        forgot_counts
            .lock()
            .unwrap()
            .get(&Lang::Wubi)
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(
        reload_counts
            .lock()
            .unwrap()
            .get(&Lang::Wubi)
            .copied()
            .unwrap_or(0),
        1
    );
    let log = events.lock().unwrap();
    let zh_unstarted_pos = log
        .iter()
        .position(|e| e == "unstarted:Chinese")
        .expect("unstarted:Chinese logged");
    let wb_reload_pos = log
        .iter()
        .position(|e| e == "reload:Wubi")
        .expect("reload:Wubi logged");
    assert!(zh_unstarted_pos < wb_reload_pos);
    assert!(core.running(Lang::Chinese).is_none());
}

#[test]
fn focus_app_resets_field_and_learning_on_genuine_switch() {
    let mut h = CoreHarness::new();
    h.core.focus_app("vault", false);
    h.core.select_language(Lang::Chinese);
    h.core.key(&Key::press(b'a' as u32, 0));

    h.core.set_field(Field::Password, false);
    assert_eq!(h.core.field(), Field::Password);
    assert!(!h.core.field_learning());
    assert_eq!(
        h.engine_state(Lang::Chinese).lock().unwrap().field,
        Field::Password
    );
    assert!(!h.engine_state(Lang::Chinese).lock().unwrap().learning);

    // Re-focusing the same app is not a genuine app switch and preserves current field state.
    h.core.focus_app("vault", false);
    assert_eq!(h.core.field(), Field::Password);
    assert!(!h.core.field_learning());

    // Wayland late_initial_settle (preserve_shift = true) preserves already-delivered field policy.
    h.core.focus_app("vault-settled", true);
    assert_eq!(h.core.field(), Field::Password);
    assert!(!h.core.field_learning());
    assert_eq!(
        h.engine_state(Lang::Chinese).lock().unwrap().field,
        Field::Password
    );
    assert!(!h.engine_state(Lang::Chinese).lock().unwrap().learning);

    // Genuine app switch (preserve_shift = false) resets field to Text and field_learning to true,
    // propagating to engines even if the host has not called set_field() yet.
    h.core.focus_app("notes", false);
    assert_eq!(h.core.field(), Field::Text);
    assert!(h.core.field_learning());
    assert_eq!(
        h.engine_state(Lang::Chinese).lock().unwrap().field,
        Field::Text
    );
    assert!(h.engine_state(Lang::Chinese).lock().unwrap().learning);

    h.core.select_language(Lang::Japanese);
    h.core.key(&Key::press(b'a' as u32, 0));
    assert_eq!(
        h.engine_state(Lang::Japanese).lock().unwrap().field,
        Field::Text
    );
    assert!(h.engine_state(Lang::Japanese).lock().unwrap().learning);

    // Global settings.learning = false still gates engine learning after focus_app reset.
    h.core.set_settings(Settings {
        learning: false,
        ..Settings::default()
    });
    h.core.set_field(Field::Password, false);
    h.core.focus_app("chat", false);
    assert_eq!(h.core.field(), Field::Text);
    assert!(h.core.field_learning());
    assert_eq!(
        h.engine_state(Lang::Chinese).lock().unwrap().field,
        Field::Text
    );
    assert!(!h.engine_state(Lang::Chinese).lock().unwrap().learning);
    assert!(!h.engine_state(Lang::Japanese).lock().unwrap().learning);
}

#[test]
fn focus_out_preserves_latin_mode_and_clears_active_engine_context_without_cold_starting() {
    let spies: Arc<Mutex<BTreeMap<Lang, Arc<Mutex<ContextSpyState>>>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let spies_clone = Arc::clone(&spies);
    let now = Arc::new(Mutex::new(TimePoint::from_secs(9000)));
    let now_clone = Arc::clone(&now);
    let settings = Settings {
        languages: vec![Lang::Chinese, Lang::Japanese],
        ..Settings::default()
    };
    let mut core = Core::new(
        Box::new(move |l| {
            // clear_wipes_context = false mirrors Pinyin/Japanese/English whose clear() retains context.
            let st = Arc::new(Mutex::new(ContextSpyState {
                clear_wipes_context: false,
                ..Default::default()
            }));
            spies_clone.lock().unwrap().insert(l, Arc::clone(&st));
            Some(Box::new(ContextSpyEngine { state: st }))
        }),
        settings,
        Arc::new(move || *now_clone.lock().unwrap()),
    );

    core.set_context("field 1 secret", "tail", true);
    let zh = Arc::clone(&spies.lock().unwrap()[&Lang::Chinese]);
    assert_eq!(zh.lock().unwrap().before, "field 1 secret");

    // Enter Shift-English (Latin) mode in Chinese.
    core.key(&Key::press(SHIFT_L, 0));
    *now.lock().unwrap() += Duration::from_millis(100);
    core.key(&Key::release(SHIFT_L, modifier::SHIFT));
    assert!(core.latin());

    // focus_out() preserves Shift-English (Latin) mode (#778/#872) while immediately clearing
    // the active engine's stale context without cold-starting stopped engines.
    core.focus_out();
    assert!(core.latin());
    assert!(zh.lock().unwrap().latin);
    assert!(zh.lock().unwrap().before.is_empty());
    assert!(zh.lock().unwrap().after.is_empty());
    assert!(!zh.lock().unwrap().selection);
    assert!(!spies.lock().unwrap().contains_key(&Lang::Japanese));

    // Calling focus_out() while the active engine is unstarted must not cold-start it.
    core.select_language(Lang::Japanese);
    assert!(!spies.lock().unwrap().contains_key(&Lang::Japanese));
    core.focus_out();
    assert!(!spies.lock().unwrap().contains_key(&Lang::Japanese));
}
