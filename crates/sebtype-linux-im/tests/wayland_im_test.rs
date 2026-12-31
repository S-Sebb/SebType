// Unit tests for SebType's Apache-2.0 Wayland IM protocol helpers and session state machine.
// Apache-2.0, SebType.
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sebtype_core::{keysym, modifier, Field, Key, Lang, Preedit, Segment};
use sebtype_linux_im::app::{
    extract_surrounding_context, AppOptions, FrontendSink, PanelUpdate, SebTypeApp,
    MAX_SURROUNDING_AFTER_BYTES, MAX_SURROUNDING_BEFORE_BYTES,
};
use sebtype_linux_im::ui::popup_controller::{PopupBackend, PopupController};
use sebtype_linux_im::ui::x11_popup::CaretRect;
use sebtype_linux_im::wayland_im::{wayland, WaylandContextSink, WaylandImSession};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScopedTempDir {
    path: PathBuf,
}

impl ScopedTempDir {
    fn new() -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("sebtype-wl-test-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn link_or_copy(src: &Path, dst: &Path) {
    #[cfg(unix)]
    {
        if std::os::unix::fs::symlink(src, dst).is_ok() {
            return;
        }
    }
    fs::copy(src, dst).expect("copy test dict");
}

fn test_app_opts(dir: &Path) -> AppOptions {
    let data_dir = dir.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    link_or_copy(
        &root.join("../../data/chinese/zh.dict"),
        &data_dir.join("zh.dict"),
    );
    link_or_copy(
        &root.join("../../data/japanese/ja.dict"),
        &data_dir.join("ja.dict"),
    );
    AppOptions {
        headless: true,
        config_dir: dir.join("cfg").to_string_lossy().into_owned(),
        data_dir: data_dir.to_string_lossy().into_owned(),
        allow_legacy_migration: false,
        ..AppOptions::default()
    }
}

fn assert_float_eq(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-4, "expected {a} ~= {b}");
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ForwardedKeyEvent {
    serial: u32,
    time: u32,
    key: u32,
    state: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreeditEvent {
    serial: u32,
    text: String,
    commit_text: String,
    cursor: i32,
    styles: Vec<wayland::PreeditStyleSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeleteSurroundingEvent {
    index: i32,
    length: u32,
}

#[derive(Default)]
struct MockWaylandSinkState {
    commits: Vec<(u32, String)>,
    preedits: Vec<PreeditEvent>,
    pending_styles: Vec<wayland::PreeditStyleSpan>,
    pending_cursor: i32,
    deletes: Vec<DeleteSurroundingEvent>,
    forwarded_keys: Vec<ForwardedKeyEvent>,
    popup_updates: Vec<PanelUpdate>,
    mod_forward_count: i32,
    last_mod_serial: u32,
    last_mod_locked: u32,
    repeat_armed: bool,
    last_repeat_delay_ms: u32,
    repeat_arm_count: i32,
    repeat_disarm_count: i32,
    popup_hide_count: i32,
    popup_hide_notice_count: i32,
}

struct MockWaylandSink {
    st: RefCell<MockWaylandSinkState>,
}

impl MockWaylandSink {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            st: RefCell::new(MockWaylandSinkState::default()),
        })
    }

    fn last_non_empty_notice(&self) -> String {
        for u in self.st.borrow().popup_updates.iter().rev() {
            if !u.notice.is_empty() {
                return u.notice.clone();
            }
        }
        String::new()
    }
}

impl WaylandContextSink for MockWaylandSink {
    fn send_commit_string(&self, serial: u32, text: &str) {
        self.st
            .borrow_mut()
            .commits
            .push((serial, text.to_string()));
    }

    fn send_preedit_styling(&self, index: u32, length: u32, style: u32) {
        self.st
            .borrow_mut()
            .pending_styles
            .push(wayland::PreeditStyleSpan {
                index,
                length,
                style,
            });
    }

    fn send_preedit_cursor(&self, index: i32) {
        self.st.borrow_mut().pending_cursor = index;
    }

    fn send_preedit_string(&self, serial: u32, text: &str, commit_text: &str) {
        let mut st = self.st.borrow_mut();
        let styles = std::mem::take(&mut st.pending_styles);
        let cursor = std::mem::take(&mut st.pending_cursor);
        st.preedits.push(PreeditEvent {
            serial,
            text: text.to_string(),
            commit_text: commit_text.to_string(),
            cursor,
            styles,
        });
    }

    fn send_delete_surrounding_text(&self, index: i32, length: u32) {
        self.st
            .borrow_mut()
            .deletes
            .push(DeleteSurroundingEvent { index, length });
    }

    fn send_forward_key(&self, serial: u32, time: u32, key: u32, state: u32) {
        self.st.borrow_mut().forwarded_keys.push(ForwardedKeyEvent {
            serial,
            time,
            key,
            state,
        });
    }

    fn send_forward_modifiers(
        &self,
        serial: u32,
        _depressed: u32,
        _latched: u32,
        locked: u32,
        _group: u32,
    ) {
        let mut st = self.st.borrow_mut();
        st.mod_forward_count += 1;
        st.last_mod_serial = serial;
        st.last_mod_locked = locked;
    }

    fn arm_repeat_timer(&self, delay_ms: u32) {
        let mut st = self.st.borrow_mut();
        st.repeat_armed = true;
        st.last_repeat_delay_ms = delay_ms;
        st.repeat_arm_count += 1;
    }

    fn disarm_repeat_timer(&self) {
        let mut st = self.st.borrow_mut();
        st.repeat_armed = false;
        st.repeat_disarm_count += 1;
    }

    fn on_popup_update(&self, update: &PanelUpdate) {
        self.st.borrow_mut().popup_updates.push(update.clone());
    }

    fn on_popup_hide(&self, _immediate: bool) {
        self.st.borrow_mut().popup_hide_count += 1;
    }

    fn on_popup_hide_notice(&self) {
        self.st.borrow_mut().popup_hide_notice_count += 1;
    }
}

fn new_session(app: &Rc<SebTypeApp>, sink: &Rc<MockWaylandSink>) -> Rc<WaylandImSession> {
    WaylandImSession::new(
        app.clone(),
        Rc::downgrade(&(sink.clone() as Rc<dyn WaylandContextSink>)),
        None,
    )
}

#[test]
fn content_policy_classification() {
    let normal = wayland::ContentPolicy {
        bypass_ime: false,
        field: Field::Text,
        learning: true,
    };
    let password = wayland::ContentPolicy {
        bypass_ime: true,
        field: Field::Password,
        learning: false,
    };
    let sensitive = wayland::ContentPolicy {
        bypass_ime: false,
        field: Field::Text,
        learning: false,
    };
    assert_eq!(wayland::content_policy_from_text_input(0, 0), normal);
    assert_eq!(
        wayland::content_policy_from_text_input(0, wayland::CONTENT_PURPOSE_PASSWORD),
        password
    );
    assert_eq!(
        wayland::content_policy_from_text_input(0, wayland::CONTENT_PURPOSE_PIN),
        password
    );
    assert_eq!(
        wayland::content_policy_from_text_input(wayland::CONTENT_HINT_HIDDEN_TEXT, 0),
        password
    );
    assert_eq!(
        wayland::content_policy_from_text_input(wayland::CONTENT_HINT_SENSITIVE_DATA, 0),
        sensitive
    );
    assert_eq!(
        wayland::content_policy_from_text_input(
            wayland::CONTENT_HINT_SENSITIVE_DATA,
            wayland::CONTENT_PURPOSE_PASSWORD
        ),
        password
    );
}

#[test]
fn utf8_delete_bytes_before_handles_multi_byte_and_emoji() {
    let text = "a日本語😀b";
    assert_eq!(wayland::utf8_delete_bytes_before(text, 15, 1), 1);
    assert_eq!(wayland::utf8_delete_bytes_before(text, 14, 1), 4);
    assert_eq!(wayland::utf8_delete_bytes_before(text, 10, 3), 9);
    assert_eq!(wayland::utf8_delete_bytes_before(text, 10, 2), 6);
    assert_eq!(wayland::utf8_delete_bytes_before(text, 10, 99), 10);
    assert_eq!(wayland::utf8_delete_bytes_before(text, 0, 2), 0);
    assert_eq!(wayland::utf8_delete_bytes_before("", 0, 2), 0);
}

#[test]
fn preedit_payload_uses_byte_offsets_and_text_input_v1_styles() {
    let mut p = Preedit::default();
    p.segments.push(Segment {
        text: "日本".to_string(),
        underline: true,
        highlight: true,
    });
    p.segments.push(Segment {
        text: "ご".to_string(),
        underline: true,
        highlight: false,
    });
    p.cursor = 6;

    let payload = wayland::build_preedit_payload(&p, "にほんご");
    assert_eq!(payload.text, "日本ご");
    assert_eq!(payload.commit_text, "にほんご");
    assert_eq!(payload.cursor_bytes, 6);
    assert_eq!(payload.styles.len(), 3);
    assert_eq!(
        payload.styles[0],
        wayland::PreeditStyleSpan {
            index: 0,
            length: 6,
            style: wayland::PREEDIT_STYLE_UNDERLINE,
        }
    );
    assert_eq!(
        payload.styles[1],
        wayland::PreeditStyleSpan {
            index: 0,
            length: 6,
            style: wayland::PREEDIT_STYLE_HIGHLIGHT,
        }
    );
    assert_eq!(
        payload.styles[2],
        wayland::PreeditStyleSpan {
            index: 6,
            length: 3,
            style: wayland::PREEDIT_STYLE_UNDERLINE,
        }
    );
}

#[test]
fn normalize_app_id() {
    assert_eq!(
        wayland::normalize_app_id("org.mozilla.firefox.desktop", ""),
        "org.mozilla.firefox"
    );
    assert_eq!(
        wayland::normalize_app_id("org.kde.konsole", ""),
        "org.kde.konsole"
    );
    assert_eq!(wayland::normalize_app_id("", "steam"), "steam");
    assert_eq!(wayland::normalize_app_id("", ""), "wayland-unknown");

    assert_float_eq(
        wayland::output_logical_width(2560, 1440, wayland::OUTPUT_TRANSFORM_NORMAL, 2),
        1280.0,
    );
    assert_float_eq(
        wayland::output_logical_width(2560, 1440, wayland::OUTPUT_TRANSFORM_180, 2),
        1280.0,
    );
    assert_float_eq(
        wayland::output_logical_width(2560, 1440, wayland::OUTPUT_TRANSFORM_90, 2),
        720.0,
    );
    assert_float_eq(
        wayland::output_logical_width(2560, 1440, wayland::OUTPUT_TRANSFORM_270, 2),
        720.0,
    );
    assert_float_eq(
        wayland::output_logical_width(2560, 1440, wayland::OUTPUT_TRANSFORM_FLIPPED_90, 1),
        1440.0,
    );
    assert_float_eq(
        wayland::output_logical_width(2560, 1440, wayland::OUTPUT_TRANSFORM_FLIPPED_270, 1),
        1440.0,
    );
}

#[test]
fn bare_shift_tap_forwards_both_press_and_release_never_stuck_shift() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.on_activate(false);
    session.on_commit_state(7);

    let key_space = 57;
    session.on_key(
        100,
        key_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        110,
        key_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    let key_left_shift = 42;
    assert!(!app.with_core_mut(|c| c.latin()));
    session.on_key(
        200,
        key_left_shift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        240,
        key_left_shift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );

    assert!(app.with_core_mut(|c| c.latin()));
    let fwds = &sink.st.borrow().forwarded_keys;
    assert_eq!(fwds.len(), 2);
    assert_eq!(
        fwds[0],
        ForwardedKeyEvent {
            serial: 7,
            time: 200,
            key: key_left_shift,
            state: wayland::KEY_STATE_PRESSED
        }
    );
    assert_eq!(
        fwds[1],
        ForwardedKeyEvent {
            serial: 7,
            time: 240,
            key: key_left_shift,
            state: wayland::KEY_STATE_RELEASED
        }
    );
}

#[test]
fn hotkeys_swallow_both_press_and_release() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.on_activate(false);
    session.on_commit_state(3);

    app.select_language(Lang::Chinese);
    let key_f = 33;
    let alt_before = app.with_core_mut(|c| c.alternate());
    session.on_key(
        10,
        key_f,
        b'F' as u32,
        modifier::CTRL | modifier::SHIFT,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        20,
        key_f,
        b'F' as u32,
        modifier::CTRL | modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_ne!(app.with_core_mut(|c| c.alternate()), alt_before);
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    app.select_language(Lang::Japanese);
    let key_grave = 41;
    let ja_alt_before = app.with_core_mut(|c| c.alternate());
    session.on_key(
        30,
        key_grave,
        b'`' as u32,
        modifier::ALT,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        40,
        key_grave,
        b'`' as u32,
        modifier::ALT,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_ne!(app.with_core_mut(|c| c.alternate()), ja_alt_before);
    assert!(sink.st.borrow().forwarded_keys.is_empty());
}

#[test]
fn repeat_timer_arms_only_for_swallowed_keys_and_cancels_on_release_or_deactivate() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_repeat_info(20, 500);
    session.on_activate(false);
    session.on_commit_state(1);

    let key_a = 30;
    session.on_key(10, key_a, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    assert!(!sink.st.borrow().repeat_armed);
    assert_eq!(sink.st.borrow().repeat_arm_count, 0);
    session.on_key(20, key_a, b'a' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);

    app.select_language(Lang::Japanese);
    session.on_key(30, key_a, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    assert!(sink.st.borrow().repeat_armed);
    assert_eq!(sink.st.borrow().last_repeat_delay_ms, 500);
    assert!(session.repeat_active());

    session.on_repeat_timer_tick();
    assert!(sink.st.borrow().repeat_armed);
    assert_eq!(sink.st.borrow().last_repeat_delay_ms, 50);

    session.on_key(40, key_a, b'a' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert!(!sink.st.borrow().repeat_armed);
    assert!(!session.repeat_active());

    let key_bs = 14;
    session.on_key(
        50,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    assert!(sink.st.borrow().repeat_armed);
    session.on_deactivate();
    assert!(!sink.st.borrow().repeat_armed);
    assert!(!session.repeat_active());
    assert!(sink.st.borrow().popup_hide_count > 0);
}

#[test]
fn password_bypasses_ime_and_sensitive_disables_learning_only() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.on_activate(false);
    app.select_language(Lang::Japanese);

    session.on_content_type(0, wayland::CONTENT_PURPOSE_PASSWORD);
    session.on_commit_state(10);
    assert!(session.content_policy().bypass_ime);
    assert_eq!(app.with_core(|c| c.field()), Field::Password);
    assert!(!app.with_core(|c| c.field_learning()));

    let key_a = 30;
    session.on_key(100, key_a, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(
        110,
        key_a,
        b'a' as u32,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));

    sink.st.borrow_mut().forwarded_keys.clear();
    session.on_content_type(wayland::CONTENT_HINT_SENSITIVE_DATA, 0);
    session.on_commit_state(11);
    assert!(!session.content_policy().bypass_ime);
    assert_eq!(app.with_core(|c| c.field()), Field::Text);
    assert!(!app.with_core(|c| c.field_learning()));

    session.on_key(200, key_a, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(
        210,
        key_a,
        b'a' as u32,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(sink.st.borrow().forwarded_keys.is_empty());
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));
}

#[test]
fn preedit_routing_and_surrounding_delete_utf8_conversion() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.on_activate(false);
    session.on_commit_state(42);

    assert!(!session.wants_preedit_in_panel(Lang::Chinese, true));
    assert!(!session.wants_preedit_in_panel(Lang::Chinese, false));
    assert!(!session.wants_preedit_in_panel(Lang::Japanese, true));
    assert!(!session.wants_preedit_in_panel(Lang::English, true));

    let inline_upd = PanelUpdate {
        preedit_in_panel: false,
        preedit: Preedit {
            segments: vec![Segment {
                text: "にほん".to_string(),
                underline: true,
                highlight: true,
            }],
            cursor: 9,
        },
        unfinished: "にほん".to_string(),
        ..PanelUpdate::default()
    };
    session.apply_update(&inline_upd);
    {
        let st = sink.st.borrow();
        assert_eq!(st.preedits.len(), 1);
        assert_eq!(st.preedits[0].serial, 42);
        assert_eq!(st.preedits[0].text, "にほん");
        assert_eq!(st.preedits[0].commit_text, "にほん");
        assert_eq!(st.preedits[0].cursor, 9);
        assert_eq!(st.preedits[0].styles.len(), 2);
    }

    session.on_surrounding_text("hello日本", 11, 11);
    let del_upd = PanelUpdate {
        delete_before: 2,
        commit: "にほん".to_string(),
        ..PanelUpdate::default()
    };
    session.apply_update(&del_upd);
    let st = sink.st.borrow();
    assert_eq!(
        st.deletes,
        vec![DeleteSurroundingEvent {
            index: -6,
            length: 6
        }]
    );
    assert_eq!(st.commits.len(), 1);
    assert_eq!(st.commits[0].1, "にほん");
}

#[test]
fn per_app_language_memory_via_active_app_id() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_active_app_id("org.mozilla.firefox.desktop");
    session.on_activate(false);
    app.select_language(Lang::Chinese);
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);

    session.set_active_app_id("org.kde.konsole.desktop");
    assert_eq!(app.with_core(|c| c.language()), Lang::English);

    session.set_active_app_id("org.mozilla.firefox");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
}

#[test]
fn preedit_emits_when_cursor_or_styling_changes_with_identical_text() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.on_activate(false);
    session.on_commit_state(5);

    let u1 = PanelUpdate {
        preedit_in_panel: false,
        preedit: Preedit {
            segments: vec![
                Segment {
                    text: "日本".to_string(),
                    underline: true,
                    highlight: true,
                },
                Segment {
                    text: "ご".to_string(),
                    underline: true,
                    highlight: false,
                },
            ],
            cursor: 6,
        },
        unfinished: "日本ご".to_string(),
        ..PanelUpdate::default()
    };
    session.apply_update(&u1);
    assert_eq!(sink.st.borrow().preedits.len(), 1);

    session.apply_update(&u1);
    assert_eq!(sink.st.borrow().preedits.len(), 1);

    let mut u2 = u1.clone();
    u2.preedit.cursor = 9;
    session.apply_update(&u2);
    assert_eq!(sink.st.borrow().preedits.len(), 2);
    assert_eq!(sink.st.borrow().preedits[1].cursor, 9);

    let mut u3 = u2.clone();
    u3.preedit.segments = vec![
        Segment {
            text: "日本".to_string(),
            underline: true,
            highlight: false,
        },
        Segment {
            text: "ご".to_string(),
            underline: true,
            highlight: true,
        },
    ];
    session.apply_update(&u3);
    let st = sink.st.borrow();
    assert_eq!(st.preedits.len(), 3);
    assert_eq!(st.preedits[2].styles.len(), 3);
    assert_eq!(
        st.preedits[2].styles[2],
        wayland::PreeditStyleSpan {
            index: 6,
            length: 3,
            style: wayland::PREEDIT_STYLE_HIGHLIGHT,
        }
    );
}

#[test]
fn chinese_inline_preedit_lifecycle_with_pinyin_row_enabled() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    assert!(app.with_core(|c| c.settings().pinyin_row));
    assert!(!session.wants_preedit_in_panel(Lang::Chinese, true));

    session.on_activate(false);
    session.on_commit_state(9);
    app.select_language(Lang::Chinese);

    let (k_n, k_i, k_h, k_a, k_o, k_space, k_bs, k_esc, k_lshift) =
        (49, 23, 35, 30, 24, 57, 14, 1, 42);
    let tap = |t: u32, kc: u32, sym: u32| {
        session.on_key(t, kc, sym, 0, wayland::KEY_STATE_PRESSED, true);
        session.on_key(t + 10, kc, sym, 0, wayland::KEY_STATE_RELEASED, true);
    };

    {
        let mut st = sink.st.borrow_mut();
        st.preedits.clear();
        st.popup_updates.clear();
        st.commits.clear();
    }
    tap(10, k_n, b'n' as u32);
    {
        let st = sink.st.borrow();
        assert_eq!(st.preedits.len(), 1);
        assert_eq!(st.preedits.last().unwrap().serial, 9);
        assert_eq!(st.preedits.last().unwrap().text, "n");
        assert_eq!(st.preedits.last().unwrap().commit_text, "n");
        assert_eq!(st.preedits.last().unwrap().cursor, 0);
        assert_eq!(
            st.preedits.last().unwrap().styles[0].style,
            wayland::PREEDIT_STYLE_UNDERLINE
        );
        assert!(st.popup_updates.last().unwrap().preedit_in_panel);
    }

    tap(30, k_i, b'i' as u32);
    tap(50, k_h, b'h' as u32);
    tap(70, k_a, b'a' as u32);
    tap(90, k_o, b'o' as u32);
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "ni hao");
    assert_eq!(
        sink.st.borrow().preedits.last().unwrap().commit_text,
        "nihao"
    );
    assert!(
        sink.st
            .borrow()
            .popup_updates
            .last()
            .unwrap()
            .preedit_in_panel
    );

    let preedits_before = sink.st.borrow().preedits.len();
    tap(110, k_space, keysym::SPACE);
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().preedits.len() > preedits_before);
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "");
    assert_eq!(sink.st.borrow().commits.len(), 1);
    assert_eq!(sink.st.borrow().commits.last().unwrap().0, 9);
    assert!(!sink.st.borrow().commits.last().unwrap().1.is_empty());

    sink.st.borrow_mut().commits.clear();
    tap(130, k_n, b'n' as u32);
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "n");
    tap(150, k_bs, keysym::BACK_SPACE);
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "");
    assert!(sink.st.borrow().commits.is_empty());

    tap(170, k_n, b'n' as u32);
    tap(190, k_i, b'i' as u32);
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "ni");
    tap(210, k_esc, keysym::ESCAPE);
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "");
    assert!(sink.st.borrow().commits.is_empty());

    tap(230, k_n, b'n' as u32);
    tap(250, k_i, b'i' as u32);
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "ni");
    session.on_key(
        270,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        290,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert!(app.with_core_mut(|c| c.latin()));
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "");
    assert_eq!(sink.st.borrow().commits.len(), 1);
    assert_eq!(sink.st.borrow().commits.last().unwrap().1, "ni");
    assert_eq!(sink.st.borrow().popup_updates.last().unwrap().notice, "abc");

    session.on_key(
        310,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        330,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert!(!app.with_core_mut(|c| c.latin()));

    sink.st.borrow_mut().commits.clear();
    tap(350, k_n, b'n' as u32);
    tap(370, k_i, b'i' as u32);
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "ni");
    let hides_before_reset = sink.st.borrow().popup_hide_count;
    session.on_reset();
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "");
    assert!(sink.st.borrow().commits.is_empty());
    assert!(sink.st.borrow().popup_hide_count > hides_before_reset);

    tap(390, k_n, b'n' as u32);
    tap(410, k_i, b'i' as u32);
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "ni");
    assert_eq!(sink.st.borrow().preedits.last().unwrap().commit_text, "ni");
    let hides_before_deact = sink.st.borrow().popup_hide_count;
    session.on_deactivate();
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().commits.is_empty());
    assert!(sink.st.borrow().popup_hide_count > hides_before_deact);
}

#[test]
fn window_focus_tracker_prioritizes_newly_activated_window_and_removes_observer_windows() {
    let active = 1u32;
    let mut tracker = wayland::WindowFocusTracker::new();

    tracker.add_window(1, false);
    tracker.set_app_id(1, "org.mozilla.firefox.desktop");
    tracker.add_window(2, true);
    tracker.set_app_id(2, "org.kde.konsole.desktop");

    assert!(!tracker.has_active_window());
    assert!(tracker.set_state(1, active, active));
    assert!(tracker.has_active_window());
    assert_eq!(tracker.active_app_id(), "org.mozilla.firefox");

    assert!(tracker.set_state(2, active, active));
    assert!(tracker.has_active_window());
    assert_eq!(tracker.active_app_id(), "org.kde.konsole");

    assert!(!tracker.set_state(1, 0, active));
    assert!(tracker.has_active_window());
    assert_eq!(tracker.active_app_id(), "org.kde.konsole");

    assert!(!tracker.set_state(2, 0, active));
    assert!(!tracker.has_active_window());
    assert_eq!(tracker.active_app_id(), "org.kde.konsole");

    tracker.remove_observer_windows();
    assert_eq!(tracker.size(), 1);
}

#[test]
fn repeated_state_forwards_outside_composition() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_repeat_info(0, 250);
    session.on_activate(false);
    session.on_commit_state(12);

    let key_bs = 14;
    session.on_key(
        100,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        350,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        383,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        420,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );

    assert!(!sink.st.borrow().repeat_armed);
    assert_eq!(sink.st.borrow().repeat_arm_count, 0);
    assert_eq!(
        sink.st.borrow().forwarded_keys,
        vec![
            ForwardedKeyEvent {
                serial: 12,
                time: 100,
                key: key_bs,
                state: wayland::KEY_STATE_PRESSED
            },
            ForwardedKeyEvent {
                serial: 12,
                time: 350,
                key: key_bs,
                state: wayland::KEY_STATE_REPEATED
            },
            ForwardedKeyEvent {
                serial: 12,
                time: 383,
                key: key_bs,
                state: wayland::KEY_STATE_REPEATED
            },
            ForwardedKeyEvent {
                serial: 12,
                time: 420,
                key: key_bs,
                state: wayland::KEY_STATE_RELEASED
            },
        ]
    );

    sink.st.borrow_mut().forwarded_keys.clear();
    app.select_language(Lang::Chinese);
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    session.on_key(
        500,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        750,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        800,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );

    assert_eq!(
        sink.st.borrow().forwarded_keys,
        vec![
            ForwardedKeyEvent {
                serial: 12,
                time: 500,
                key: key_bs,
                state: wayland::KEY_STATE_PRESSED
            },
            ForwardedKeyEvent {
                serial: 12,
                time: 750,
                key: key_bs,
                state: wayland::KEY_STATE_REPEATED
            },
            ForwardedKeyEvent {
                serial: 12,
                time: 800,
                key: key_bs,
                state: wayland::KEY_STATE_RELEASED
            },
        ]
    );
}

#[test]
fn repeated_state_respects_repeat_rate_and_in_session_transitions() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_repeat_info(0, 250);
    session.on_activate(false);
    session.on_commit_state(4);
    app.select_language(Lang::Japanese);

    let key_a = 30;
    let key_bs = 14;
    session.on_key(100, key_a, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    assert!(!sink.st.borrow().repeat_armed);
    assert!(!session.repeat_active());
    let preedit_press = app.with_core_mut(|c| c.preedit().text());
    assert!(!preedit_press.is_empty());

    session.on_key(
        350,
        key_a,
        b'a' as u32,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    let preedit_rep1 = app.with_core_mut(|c| c.preedit().text());
    assert!(preedit_rep1.len() > preedit_press.len());

    session.on_key(
        383,
        key_a,
        b'a' as u32,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    let preedit_rep2 = app.with_core_mut(|c| c.preedit().text());
    assert!(preedit_rep2.len() > preedit_rep1.len());

    session.on_key(
        420,
        key_a,
        b'a' as u32,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.set_repeat_info(25, 400);
    session.on_key(
        500,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    assert!(sink.st.borrow().repeat_armed);
    assert!(session.repeat_active());
    let preedit_bs1 = app.with_core_mut(|c| c.preedit().text());
    assert!(preedit_bs1.len() < preedit_rep2.len());

    session.on_key(
        750,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    assert_eq!(app.with_core_mut(|c| c.preedit().text()), preedit_bs1);
    assert!(sink.st.borrow().repeat_armed);
    assert!(session.repeat_active());
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.on_repeat_timer_tick();
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().forwarded_keys.is_empty());
    session.on_repeat_timer_tick();
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.on_key(
        820,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    assert!(sink.st.borrow().forwarded_keys.is_empty());
    assert!(session.repeat_active());

    session.on_repeat_timer_tick();
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);
    assert_eq!(
        sink.st.borrow().forwarded_keys[0].state,
        wayland::KEY_STATE_PRESSED
    );
    assert_eq!(
        sink.st.borrow().forwarded_keys[1].state,
        wayland::KEY_STATE_RELEASED
    );

    session.on_key(
        900,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(!sink.st.borrow().repeat_armed);
    assert!(!session.repeat_active());
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);
}

#[test]
fn repeated_state_forwards_in_bypass_ime_fields() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_repeat_info(0, 250);
    session.on_activate(false);
    app.select_language(Lang::Japanese);
    session.on_content_type(0, wayland::CONTENT_PURPOSE_PASSWORD);
    session.on_commit_state(20);
    assert!(session.content_policy().bypass_ime);

    let key_bs = 14;
    session.on_key(
        100,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        350,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        383,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        420,
        key_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );

    assert_eq!(
        sink.st.borrow().forwarded_keys,
        vec![
            ForwardedKeyEvent {
                serial: 20,
                time: 100,
                key: key_bs,
                state: wayland::KEY_STATE_PRESSED
            },
            ForwardedKeyEvent {
                serial: 20,
                time: 350,
                key: key_bs,
                state: wayland::KEY_STATE_REPEATED
            },
            ForwardedKeyEvent {
                serial: 20,
                time: 383,
                key: key_bs,
                state: wayland::KEY_STATE_REPEATED
            },
            ForwardedKeyEvent {
                serial: 20,
                time: 420,
                key: key_bs,
                state: wayland::KEY_STATE_RELEASED
            },
        ]
    );
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(!sink.st.borrow().repeat_armed);

    sink.st.borrow_mut().forwarded_keys.clear();
    session.on_content_type(0, wayland::CONTENT_PURPOSE_PIN);
    session.on_commit_state(21);
    assert!(session.content_policy().bypass_ime);

    let key_a = 30;
    session.on_key(500, key_a, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(
        750,
        key_a,
        b'a' as u32,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        800,
        key_a,
        b'a' as u32,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );

    assert_eq!(
        sink.st.borrow().forwarded_keys,
        vec![
            ForwardedKeyEvent {
                serial: 21,
                time: 500,
                key: key_a,
                state: wayland::KEY_STATE_PRESSED
            },
            ForwardedKeyEvent {
                serial: 21,
                time: 750,
                key: key_a,
                state: wayland::KEY_STATE_REPEATED
            },
            ForwardedKeyEvent {
                serial: 21,
                time: 800,
                key: key_a,
                state: wayland::KEY_STATE_RELEASED
            },
        ]
    );
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
}

#[test]
fn repeated_state_swallowed_to_forwarded_transition_balances_release() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_repeat_info(0, 250);
    session.on_activate(false);
    session.on_commit_state(15);
    app.select_language(Lang::Chinese);

    let (k_n, k_i, k_bs) = (49, 23, 14);
    session.on_key(10, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(20, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    session.on_key(30, k_i, b'i' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(40, k_i, b'i' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.on_key(
        100,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.on_key(
        350,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.on_key(
        383,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        416,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    assert_eq!(
        sink.st.borrow().forwarded_keys,
        vec![
            ForwardedKeyEvent {
                serial: 15,
                time: 383,
                key: k_bs,
                state: wayland::KEY_STATE_PRESSED
            },
            ForwardedKeyEvent {
                serial: 15,
                time: 416,
                key: k_bs,
                state: wayland::KEY_STATE_REPEATED
            },
        ]
    );

    session.on_key(
        450,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 3);
    assert_eq!(
        sink.st.borrow().forwarded_keys[2],
        ForwardedKeyEvent {
            serial: 15,
            time: 450,
            key: k_bs,
            state: wayland::KEY_STATE_RELEASED
        }
    );

    sink.st.borrow_mut().forwarded_keys.clear();
    session.on_key(500, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(510, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    session.on_key(
        520,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        530,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.on_key(
        560,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        580,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(
        sink.st.borrow().forwarded_keys,
        vec![
            ForwardedKeyEvent {
                serial: 15,
                time: 560,
                key: k_bs,
                state: wayland::KEY_STATE_REPEATED
            },
            ForwardedKeyEvent {
                serial: 15,
                time: 580,
                key: k_bs,
                state: wayland::KEY_STATE_RELEASED
            },
        ]
    );

    sink.st.borrow_mut().forwarded_keys.clear();
    session.on_key(600, k_n, b'n' as u32, 0, wayland::KEY_STATE_REPEATED, true);
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().forwarded_keys.is_empty());
    session.on_key(620, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert_eq!(
        sink.st.borrow().forwarded_keys,
        vec![ForwardedKeyEvent {
            serial: 15,
            time: 620,
            key: k_n,
            state: wayland::KEY_STATE_RELEASED
        }]
    );
}

#[test]
fn repeat_timer_tick_continues_forwarding_after_preedit_empties() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_repeat_info(20, 500);
    session.on_activate(false);
    session.on_commit_state(8);
    app.select_language(Lang::Chinese);

    let (k_n, k_i, k_bs) = (49, 23, 14);
    session.on_key(10, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(20, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    session.on_key(30, k_i, b'i' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(40, k_i, b'i' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));

    session.on_key(
        100,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    assert!(session.repeat_active());
    assert!(sink.st.borrow().repeat_armed);
    assert_eq!(sink.st.borrow().last_repeat_delay_ms, 500);
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.on_repeat_timer_tick();
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(session.repeat_active());
    assert!(sink.st.borrow().repeat_armed);
    assert_eq!(sink.st.borrow().last_repeat_delay_ms, 50);
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.on_repeat_timer_tick();
    assert!(session.repeat_active());
    assert!(sink.st.borrow().repeat_armed);
    assert_eq!(sink.st.borrow().last_repeat_delay_ms, 50);
    assert_eq!(
        sink.st.borrow().forwarded_keys,
        vec![
            ForwardedKeyEvent {
                serial: 8,
                time: 650,
                key: k_bs,
                state: wayland::KEY_STATE_PRESSED
            },
            ForwardedKeyEvent {
                serial: 8,
                time: 650,
                key: k_bs,
                state: wayland::KEY_STATE_RELEASED
            },
        ]
    );

    session.on_repeat_timer_tick();
    assert!(session.repeat_active());
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 4);
    assert_eq!(
        sink.st.borrow().forwarded_keys[2],
        ForwardedKeyEvent {
            serial: 8,
            time: 700,
            key: k_bs,
            state: wayland::KEY_STATE_PRESSED
        }
    );
    assert_eq!(
        sink.st.borrow().forwarded_keys[3],
        ForwardedKeyEvent {
            serial: 8,
            time: 700,
            key: k_bs,
            state: wayland::KEY_STATE_RELEASED
        }
    );

    session.on_key(
        720,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(!session.repeat_active());
    assert!(!sink.st.borrow().repeat_armed);
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 4);

    session.on_key(800, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    assert!(session.repeat_active());
    assert!(sink.st.borrow().repeat_armed);
    session.set_repeat_info(0, 250);
    assert!(!session.repeat_active());
    assert!(!sink.st.borrow().repeat_armed);
    session.on_key(820, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
}

#[test]
fn held_toggle_shortcut_toggles_once_and_releases_cleanly() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_repeat_info(0, 250);
    session.on_activate(false);
    session.on_commit_state(30);
    app.select_language(Lang::Chinese);

    let key_f = 33;
    let alt_init = app.with_core_mut(|c| c.alternate());
    session.on_key(
        100,
        key_f,
        b'F' as u32,
        modifier::CTRL | modifier::SHIFT,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    assert_ne!(app.with_core_mut(|c| c.alternate()), alt_init);
    session.on_key(
        350,
        key_f,
        b'F' as u32,
        modifier::CTRL | modifier::SHIFT,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        383,
        key_f,
        b'F' as u32,
        modifier::CTRL | modifier::SHIFT,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        416,
        key_f,
        b'F' as u32,
        modifier::CTRL | modifier::SHIFT,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    assert_ne!(app.with_core_mut(|c| c.alternate()), alt_init);
    session.on_key(
        450,
        key_f,
        b'F' as u32,
        modifier::CTRL | modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    session.set_repeat_info(20, 400);
    let alt_before_timer = app.with_core_mut(|c| c.alternate());
    session.on_key(
        500,
        key_f,
        b'F' as u32,
        modifier::CTRL | modifier::SHIFT,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    assert_ne!(app.with_core_mut(|c| c.alternate()), alt_before_timer);
    session.on_repeat_timer_tick();
    session.on_repeat_timer_tick();
    session.on_repeat_timer_tick();
    assert_ne!(app.with_core_mut(|c| c.alternate()), alt_before_timer);
    session.on_key(
        700,
        key_f,
        b'F' as u32,
        modifier::CTRL | modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(!session.repeat_active());
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    assert!(!app.with_core_mut(|c| c.key(&Key::new(b'F' as u32, 0, true))));

    session.set_repeat_info(0, 250);
    let key_space = 57;
    let lang_before = app.with_core(|c| c.language());
    session.on_key(
        800,
        key_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    let lang_after = app.with_core(|c| c.language());
    assert_ne!(lang_after, lang_before);
    session.on_key(
        1050,
        key_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    session.on_key(
        1083,
        key_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_REPEATED,
        true,
    );
    assert_eq!(app.with_core(|c| c.language()), lang_after);
    session.on_key(
        1120,
        key_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(sink.st.borrow().forwarded_keys.is_empty());
    assert!(!app.with_core_mut(|c| c.key(&Key::new(keysym::SPACE, 0, true))));
}

#[test]
fn compact_notice_pill_on_shift_tap_caps_lock_and_language_switch() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.on_activate(false);
    session.on_commit_state(1);

    let (k_space, k_lshift, k_caps) = (57, 42, 58);

    sink.st.borrow_mut().popup_updates.clear();
    session.on_key(
        100,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        110,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert_eq!(sink.st.borrow().popup_updates[0].notice, "中");

    sink.st.borrow_mut().popup_updates.clear();
    session.on_key(
        200,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        240,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert!(app.with_core_mut(|c| c.latin()));
    assert_eq!(sink.last_non_empty_notice(), "abc");

    sink.st.borrow_mut().popup_updates.clear();
    session.on_key(
        300,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        340,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert!(!app.with_core_mut(|c| c.latin()));
    assert_eq!(sink.last_non_empty_notice(), "中");

    sink.st.borrow_mut().popup_updates.clear();
    session.on_key(
        400,
        k_caps,
        keysym::CAPS_LOCK,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        420,
        k_caps,
        keysym::CAPS_LOCK,
        modifier::LOCK,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert_eq!(sink.last_non_empty_notice(), "ABC");

    sink.st.borrow_mut().popup_updates.clear();
    session.on_key(
        500,
        k_caps,
        keysym::CAPS_LOCK,
        modifier::LOCK,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        520,
        k_caps,
        keysym::CAPS_LOCK,
        0,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert_eq!(sink.last_non_empty_notice(), "中");

    sink.st.borrow_mut().popup_updates.clear();
    session.on_key(
        600,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        610,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    assert_eq!(sink.last_non_empty_notice(), "en");
}

#[test]
fn late_active_app_id_during_in_flight_shift_tap_preserves_switch() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    let k_lshift = 42;

    session.set_active_app_id("com.t3tools.T3Code");
    session.on_activate(false);
    app.select_language(Lang::Chinese);
    session.on_deactivate();

    session.set_active_app_id("qq");
    session.on_activate(false);
    app.select_language(Lang::Chinese);
    session.on_deactivate();

    session.on_activate(false);
    session.on_commit_state(1);
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(!app.with_core_mut(|c| c.latin()));

    sink.st.borrow_mut().popup_updates.clear();
    session.on_key(
        100,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.set_active_app_id("com.t3tools.T3Code");
    session.on_key(
        140,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );

    assert_eq!(session.active_app_id(), "com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(app.with_core_mut(|c| c.latin()));
    assert_eq!(sink.st.borrow().popup_updates.last().unwrap().notice, "abc");
    session.on_deactivate();

    session.set_active_app_id("org.kde.konsole");
    session.on_activate(false);
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    session.on_deactivate();

    session.on_activate(false);
    session.on_commit_state(2);
    assert_eq!(app.with_core(|c| c.language()), Lang::English);

    session.on_key(
        200,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    session.on_key(
        240,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );

    assert_eq!(session.active_app_id(), "com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(app.with_core_mut(|c| c.latin()));
}

#[test]
fn late_active_app_id_after_shift_tap_or_win_space_preserves_toggle_and_per_app_memory() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    let (k_lshift, k_space) = (42, 57);

    session.set_active_app_id("com.t3tools.T3Code");
    session.on_activate(false);
    app.select_language(Lang::Chinese);
    session.on_deactivate();

    session.set_active_app_id("org.kde.konsole");
    session.on_activate(false);
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    session.on_deactivate();

    session.set_active_app_id("qq");
    session.on_activate(false);
    app.select_language(Lang::Chinese);
    session.on_deactivate();

    // 1. Late setActiveAppId AFTER a completed Shift tap must NOT undo Shift-English ("abc").
    session.on_activate(false);
    session.on_commit_state(10);
    session.on_key(
        100,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        140,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert!(app.with_core_mut(|c| c.latin()));

    let hides_before = sink.st.borrow().popup_hide_count;
    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(session.active_app_id(), "com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(app.with_core_mut(|c| c.latin()));
    assert_eq!(sink.st.borrow().popup_hide_count, hides_before);
    session.on_deactivate();

    // 2. Late setActiveAppId AFTER Win+Space must NOT snap language back, and must keep previous app's language.
    session.set_active_app_id("qq");
    session.on_activate(false);
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    session.on_deactivate();

    session.on_activate(false);
    session.on_commit_state(11);
    session.on_key(
        200,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        210,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(app.with_core(|c| c.language()), Lang::English);

    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    session.on_deactivate();

    session.set_active_app_id("qq");
    session.on_activate(false);
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    session.on_deactivate();

    session.set_active_app_id("com.t3tools.T3Code");
    session.on_activate(false);
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    session.on_deactivate();

    // 3. Normal late setActiveAppId with NO user override still restores the target app's remembered language.
    session.set_active_app_id("qq");
    session.on_activate(false);
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    session.on_deactivate();

    session.on_activate(false);
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    session.set_active_app_id("org.kde.konsole");
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    session.on_deactivate();

    // 4. Intermediate "wayland-unknown" before real app_id still protects Shift-English.
    session.set_active_app_id("qq");
    session.on_activate(false);
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    session.on_deactivate();

    session.on_activate(false);
    session.on_key(
        300,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        340,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert!(app.with_core_mut(|c| c.latin()));
    session.set_active_app_id("");
    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(session.active_app_id(), "com.t3tools.T3Code");
    assert!(app.with_core_mut(|c| c.latin()));
}

#[test]
fn empty_preedit_reset_preserves_in_flight_shift_and_switch_notice_pill() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.on_activate(false);
    session.on_commit_state(5);
    app.select_language(Lang::Chinese);

    let (k_lshift, k_n, k_i, k_a, k_bs) = (42, 49, 23, 30, 14);

    let hides_before = sink.st.borrow().popup_hide_count;
    sink.st.borrow_mut().popup_updates.clear();
    session.on_key(
        100,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_reset();
    assert_eq!(sink.st.borrow().popup_hide_count, hides_before);

    session.on_key(
        140,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert!(app.with_core_mut(|c| c.latin()));
    assert_eq!(sink.st.borrow().popup_updates.last().unwrap().notice, "abc");

    session.on_reset();
    assert_eq!(sink.st.borrow().popup_hide_count, hides_before);

    session.on_key(
        200,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        240,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert!(!app.with_core_mut(|c| c.latin()));

    session.on_key(300, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(310, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    session.on_key(320, k_i, b'i' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(330, k_i, b'i' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));

    sink.st.borrow_mut().commits.clear();
    let preedits_before_zh = sink.st.borrow().preedits.len();
    session.on_reset();
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().commits.is_empty());
    assert!(sink.st.borrow().preedits.len() > preedits_before_zh);
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "");
    assert!(sink.st.borrow().popup_hide_count > hides_before);

    app.select_language(Lang::Japanese);
    session.on_key(400, k_a, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(410, k_a, b'a' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));
    let hides_before_ja = sink.st.borrow().popup_hide_count;
    let preedits_before_ja = sink.st.borrow().preedits.len();
    session.on_reset();
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(sink.st.borrow().preedits.len() > preedits_before_ja);
    assert_eq!(sink.st.borrow().preedits.last().unwrap().text, "");
    assert!(sink.st.borrow().popup_hide_count > hides_before_ja);

    session.set_repeat_info(20, 400);
    app.select_language(Lang::Chinese);
    session.on_key(500, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(510, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));
    session.on_key(
        520,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(session.repeat_active());
    assert!(sink.st.borrow().repeat_armed);

    let hides_before_rep = sink.st.borrow().popup_hide_count;
    session.on_reset();
    assert!(!session.repeat_active());
    assert!(!sink.st.borrow().repeat_armed);
    assert_eq!(sink.st.borrow().popup_hide_count, hides_before_rep);
    session.on_key(
        560,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
}

#[test]
fn mid_session_app_switch_after_synced_activation_or_grace_preserves_per_app_memory() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let now = Rc::new(RefCell::new(Instant::now()));
    let clock = {
        let now_c = now.clone();
        Rc::new(move || *now_c.borrow())
    };
    let session = WaylandImSession::new(
        app.clone(),
        Rc::downgrade(&(sink.clone() as Rc<dyn WaylandContextSink>)),
        Some(clock),
    );

    let (k_space, k_n) = (57, 49);

    session.set_active_app_id("app-b");
    session.on_activate(true);
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    session.on_deactivate();

    session.set_active_app_id("app-a");
    session.on_activate(true);
    session.on_commit_state(1);
    assert_eq!(app.with_core(|c| c.language()), Lang::English);

    session.on_key(
        100,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        110,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    session.on_key(120, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(130, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert!(!app.with_core_mut(|c| c.preedit().is_empty()));

    *now.borrow_mut() += Duration::from_millis(5);
    session.set_active_app_id("app-b");
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    session.on_deactivate();

    session.set_active_app_id("app-a");
    session.on_activate(true);
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    session.on_deactivate();

    session.set_active_app_id("app-b");
    session.on_activate(false);
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    session.on_key(
        200,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        210,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);

    *now.borrow_mut() += Duration::from_millis(500);
    session.set_active_app_id("app-c");
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    session.on_deactivate();

    session.set_active_app_id("app-b");
    session.on_activate(true);
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
}

#[test]
fn completed_shift_tap_in_stale_english_replays_when_late_settled_app_is_chinese() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let now = Rc::new(RefCell::new(Instant::now()));
    let clock = {
        let now_c = now.clone();
        Rc::new(move || *now_c.borrow())
    };
    let session = WaylandImSession::new(
        app.clone(),
        Rc::downgrade(&(sink.clone() as Rc<dyn WaylandContextSink>)),
        Some(clock),
    );

    let (k_lshift, k_rshift, k_a) = (42, 54, 30);

    session.set_active_app_id("com.t3tools.T3Code");
    session.on_activate(true);
    app.select_language(Lang::Chinese);
    session.on_deactivate();

    session.set_active_app_id("org.kde.konsole");
    session.on_activate(true);
    assert_eq!(app.with_core(|c| c.language()), Lang::English);
    session.on_deactivate();

    // 1. Completed Shift tap within grace -> replays into Chinese abc.
    session.on_activate(false);
    session.on_commit_state(3);
    assert_eq!(app.with_core(|c| c.language()), Lang::English);

    sink.st.borrow_mut().forwarded_keys.clear();
    sink.st.borrow_mut().popup_updates.clear();
    session.on_key(
        100,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    *now.borrow_mut() += Duration::from_millis(40);
    session.on_key(
        140,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);

    *now.borrow_mut() += Duration::from_millis(30);
    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(app.with_core_mut(|c| c.latin()));
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);
    assert_eq!(sink.st.borrow().popup_updates.last().unwrap().notice, "abc");
    session.on_deactivate();

    // 2. Shift+A chord must NOT replay.
    session.set_active_app_id("org.kde.konsole");
    session.on_activate(true);
    session.on_deactivate();

    session.on_activate(false);
    session.on_key(
        200,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    session.on_key(
        210,
        k_a,
        b'A' as u32,
        modifier::SHIFT,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        220,
        k_a,
        b'A' as u32,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    session.on_key(
        230,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    *now.borrow_mut() += Duration::from_millis(20);
    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(!app.with_core_mut(|c| c.latin()));
    session.on_deactivate();

    // 3. Typing 'a' right after completed Shift tap must NOT cancel replay.
    session.set_active_app_id("org.kde.konsole");
    session.on_activate(true);
    session.on_deactivate();

    session.on_activate(false);
    session.on_key(
        300,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    *now.borrow_mut() += Duration::from_millis(40);
    session.on_key(
        340,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    session.on_key(350, k_a, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(360, k_a, b'a' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    *now.borrow_mut() += Duration::from_millis(20);
    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(app.with_core_mut(|c| c.latin()));
    session.on_deactivate();

    // 4. Tapping Shift_L then Shift_R cancels out.
    session.set_active_app_id("org.kde.konsole");
    session.on_activate(true);
    session.on_deactivate();

    session.on_activate(false);
    session.on_key(
        400,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    *now.borrow_mut() += Duration::from_millis(20);
    session.on_key(
        420,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    session.on_key(
        440,
        k_rshift,
        keysym::SHIFT_R,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    *now.borrow_mut() += Duration::from_millis(20);
    session.on_key(
        460,
        k_rshift,
        keysym::SHIFT_R,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    *now.borrow_mut() += Duration::from_millis(20);
    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(!app.with_core_mut(|c| c.latin()));
    session.on_deactivate();

    // 5. Past 300 ms grace -> no replay.
    session.set_active_app_id("org.kde.konsole");
    session.on_activate(true);
    session.on_deactivate();

    session.on_activate(false);
    session.on_key(
        500,
        k_lshift,
        keysym::SHIFT_L,
        0,
        wayland::KEY_STATE_PRESSED,
        false,
    );
    *now.borrow_mut() += Duration::from_millis(40);
    session.on_key(
        540,
        k_lshift,
        keysym::SHIFT_L,
        modifier::SHIFT,
        wayland::KEY_STATE_RELEASED,
        false,
    );
    *now.borrow_mut() += Duration::from_millis(400);
    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    assert!(!app.with_core_mut(|c| c.latin()));
}

#[test]
fn extract_surrounding_context_utf8_slicing_and_selection() {
    let text = "你好😀世界";

    let idle = extract_surrounding_context(
        text,
        10,
        10,
        MAX_SURROUNDING_BEFORE_BYTES,
        MAX_SURROUNDING_AFTER_BYTES,
    );
    assert_eq!(idle.before, "你好😀");
    assert_eq!(idle.after, "世界");
    assert!(!idle.selection);

    let fwd = extract_surrounding_context(
        text,
        10,
        6,
        MAX_SURROUNDING_BEFORE_BYTES,
        MAX_SURROUNDING_AFTER_BYTES,
    );
    assert_eq!(fwd.before, "你好");
    assert_eq!(fwd.after, "世界");
    assert!(fwd.selection);

    let back = extract_surrounding_context(
        text,
        3,
        10,
        MAX_SURROUNDING_BEFORE_BYTES,
        MAX_SURROUNDING_AFTER_BYTES,
    );
    assert_eq!(back.before, "你");
    assert_eq!(back.after, "世界");
    assert!(back.selection);

    let long_before = "汉".repeat(400);
    let long_after = "字".repeat(30);
    let combined = format!("{long_before}{long_after}");
    let capped = extract_surrounding_context(
        &combined,
        long_before.len() as u32,
        long_before.len() as u32,
        MAX_SURROUNDING_BEFORE_BYTES,
        MAX_SURROUNDING_AFTER_BYTES,
    );
    assert!(capped.before.len() <= MAX_SURROUNDING_BEFORE_BYTES);
    assert_eq!(capped.before.len() % 3, 0);
    assert_eq!(capped.before.len(), 999);
    assert!(capped.after.len() <= MAX_SURROUNDING_AFTER_BYTES);
    assert_eq!(capped.after.len() % 3, 0);
    assert_eq!(capped.after.len(), 63);
    assert!(!capped.selection);

    let snapped = extract_surrounding_context(
        "你好世界",
        4,
        4,
        MAX_SURROUNDING_BEFORE_BYTES,
        MAX_SURROUNDING_AFTER_BYTES,
    );
    assert_eq!(snapped.before, "你");
    assert_eq!(snapped.after, "世界");
    assert!(!snapped.selection);
}

#[test]
fn mid_char_surrounding_cursor_never_panics_on_ctrl_backspace_or_delete_before() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.on_activate(true);
    session.on_commit_state(1);
    app.select_language(Lang::Chinese);

    // Case 1: "你好" with mid-character cursor byte offset 1 + Ctrl+Backspace (press, repeat, release).
    let k_bs = 14;
    session.set_repeat_info(20, 400);
    session.on_surrounding_text("你好", 1, 1);
    session.on_key(
        10,
        k_bs,
        keysym::BACK_SPACE,
        modifier::CTRL,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_repeat_timer_tick();
    session.on_key(
        20,
        k_bs,
        keysym::BACK_SPACE,
        modifier::CTRL,
        wayland::KEY_STATE_RELEASED,
        true,
    );

    // Case 2: "你好" with mid-character cursor byte offset 4 (inside "好") + delete_before = 1.
    // Cursor 4 floors to char boundary 3 (after "你"), so deleting 1 code point removes "你" (3 bytes).
    sink.st.borrow_mut().deletes.clear();
    session.on_surrounding_text("你好", 4, 4);
    let del_upd = PanelUpdate {
        delete_before: 1,
        ..PanelUpdate::default()
    };
    session.apply_update(&del_upd);
    assert_eq!(
        sink.st.borrow().deletes,
        vec![DeleteSurroundingEvent {
            index: -3,
            length: 3
        }]
    );

    // Also verify utf8_delete_bytes_before floors a direct mid-char offset cleanly.
    assert_eq!(wayland::utf8_delete_bytes_before("你好", 4, 1), 3);
    assert_eq!(wayland::utf8_delete_bytes_before("你好", 1, 1), 0);
}

#[test]
fn trusted_scope_rejects_wayland_unknown_and_clears_on_deactivate() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let now = Rc::new(RefCell::new(Instant::now()));
    let clock = {
        let now_c = now.clone();
        Rc::new(move || *now_c.borrow())
    };
    let session = WaylandImSession::new(
        app.clone(),
        Rc::downgrade(&(sink.clone() as Rc<dyn WaylandContextSink>)),
        Some(clock),
    );

    session.on_activate(false);
    session.on_commit_state(1);
    assert!(app.with_core(|c| c.active_scope().is_empty()));

    session.set_active_app_id("org.mozilla.firefox.desktop");
    assert_eq!(
        app.with_core(|c| c.active_scope().to_string()),
        "org.mozilla.firefox"
    );

    session.on_deactivate();
    assert!(app.with_core(|c| c.active_scope().is_empty()));

    session.on_activate(true);
    session.on_commit_state(2);
    assert_eq!(
        app.with_core(|c| c.active_scope().to_string()),
        "org.mozilla.firefox"
    );

    session.on_deactivate();
    assert!(app.with_core(|c| c.active_scope().is_empty()));
    session.on_activate(false);
    session.on_commit_state(3);
    assert_eq!(session.active_app_id(), "org.mozilla.firefox");
    assert!(app.with_core(|c| c.active_scope().is_empty()));
    session.set_active_app_id("org.mozilla.firefox.desktop");
    assert_eq!(
        app.with_core(|c| c.active_scope().to_string()),
        "org.mozilla.firefox"
    );

    session.on_deactivate();
    session.on_activate(false);
    session.on_commit_state(4);
    assert!(app.with_core(|c| c.active_scope().is_empty()));
    session.set_active_app_id("org.kde.kate.desktop");
    assert_eq!(
        app.with_core(|c| c.active_scope().to_string()),
        "org.kde.kate"
    );

    session.clear_active_app_scope();
    assert_eq!(session.active_app_id(), "org.kde.kate");
    assert!(app.with_core(|c| c.active_scope().is_empty()));
    session.set_active_app_id("org.kde.kate.desktop");
    assert_eq!(
        app.with_core(|c| c.active_scope().to_string()),
        "org.kde.kate"
    );

    session.on_deactivate();
    session.set_active_app_id("wayland-unknown");
    session.on_activate(false);
    session.on_commit_state(5);
    assert!(app.with_core(|c| c.active_scope().is_empty()));
    let k_space = 57;
    session.on_key(
        10,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        20,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);
    session.set_active_app_id("com.t3tools.T3Code");
    assert_eq!(
        app.with_core(|c| c.active_scope().to_string()),
        "com.t3tools.T3Code"
    );
}

#[test]
fn hybrid_surrounding_text_dedup_composing_and_password_gating() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_active_app_id("org.kde.kate");
    session.on_activate(true);
    session.on_commit_state(1);
    app.select_language(Lang::Chinese);

    app.with_core_mut(|c| c.stop(Lang::Chinese));
    assert!(app.with_core_mut(|c| c.running(Lang::Chinese).is_none()));
    session.on_surrounding_text("未启动时的上下文", 24, 24);
    session.on_commit_state(2);
    assert!(app.with_core_mut(|c| c.running(Lang::Chinese).is_none()));
    assert_eq!(session.context_push_count(), 0);

    assert!(app.with_core_mut(|c| c.engine(Lang::Chinese).is_some()));
    session.on_surrounding_text("今天天气不错", 18, 18);
    session.on_commit_state(3);
    assert_eq!(session.context_push_count(), 1);

    session.on_surrounding_text("今天天气不错", 18, 18);
    session.on_commit_state(4);
    assert_eq!(session.context_push_count(), 1);

    session.on_surrounding_text("今天天气真好", 18, 18);
    session.on_commit_state(5);
    assert_eq!(session.context_push_count(), 2);

    let k_n = 49;
    session.on_key(100, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(110, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert!(app.with_core_mut(|c| c
        .running(Lang::Chinese)
        .map(|e| e.composing())
        .unwrap_or(false)));
    session.on_surrounding_text("今天天气真好n", 19, 19);
    session.on_commit_state(6);
    assert_eq!(session.context_push_count(), 2);

    session.on_deactivate();
    session.on_activate(true);
    let pushes_before_pwd = session.context_push_count();
    session.on_surrounding_text("super-secret-password", 21, 21);
    session.on_content_type(0, wayland::CONTENT_PURPOSE_PASSWORD);
    session.on_commit_state(7);
    assert_eq!(session.context_push_count(), pushes_before_pwd);
    assert_eq!(app.with_core(|c| c.field()), Field::Password);
    assert!(app.with_core(|c| c.active_scope().is_empty()));
}

#[test]
fn commit_updates_surrounding_optimistically_and_idle_key_clears_stale_snapshot() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_active_app_id("org.kde.kate");
    session.on_activate(true);
    session.on_commit_state(1);
    app.select_language(Lang::Chinese);
    assert!(app.with_core_mut(|c| c.engine(Lang::Chinese).is_some()));

    session.on_surrounding_text("你好", 6, 6);
    session.on_commit_state(2);
    assert_eq!(session.context_push_count(), 1);

    let commit_upd = PanelUpdate {
        commit: "世界".to_string(),
        ..PanelUpdate::default()
    };
    session.apply_update(&commit_upd);

    // Optimistic commit preserves surrounding text ("你好世界") and invalidates pushed context,
    // so the next typing key pushes the updated context even without a compositor re-push.
    let (k_n, k_esc, k_bs) = (49, 1, 14);
    session.on_key(100, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(110, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert_eq!(session.context_push_count(), 2);

    session.on_key(
        120,
        k_esc,
        keysym::ESCAPE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        130,
        k_esc,
        keysym::ESCAPE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    session.on_surrounding_text("你好世界", 12, 12);
    session.on_commit_state(3);
    assert_eq!(session.context_push_count(), 3);
    // An idle non-taken key still clears the stale surrounding snapshot.
    session.on_key(
        140,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        150,
        k_bs,
        keysym::BACK_SPACE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    session.on_key(160, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(170, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert_eq!(session.context_push_count(), 3);
}

#[test]
fn null_and_invalid_utf8_surrounding_text_do_not_flush_pending_turn() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_active_app_id("org.kde.kate");
    session.on_activate(true);
    session.on_commit_state(1);
    app.select_language(Lang::Chinese);

    let tap = |t: u32, kc: u32, sym: u32| {
        session.on_key(t, kc, sym, 0, wayland::KEY_STATE_PRESSED, true);
        session.on_key(t + 5, kc, sym, 0, wayland::KEY_STATE_RELEASED, true);
    };
    for (i, (kc, ch)) in [
        (49, b'n'),
        (23, b'i'),
        (35, b'h'),
        (30, b'a'),
        (24, b'o'),
        (57, b' '),
    ]
    .into_iter()
    .enumerate()
    {
        tap(10 + (i as u32) * 20, kc, ch as u32);
    }
    assert!(!sink.st.borrow().commits.is_empty());
    assert!(app
        .with_core(|c| c.recent_context().recent_text("org.kde.kate", 1024))
        .is_empty());

    // Push valid surrounding text first.
    session.on_surrounding_text_bytes(Some("你好".as_bytes()), 6, 6);
    session.on_commit_state(2);
    assert_eq!(session.context_push_count(), 1);
    assert!(app
        .with_core(|c| c.recent_context().recent_text("org.kde.kate", 1024))
        .is_empty());

    // NULL surrounding_text must clear cached surrounding state without fabricating "" or flushing pending_turn.
    session.on_surrounding_text_bytes(None, 0, 0);
    session.on_commit_state(3);
    assert_eq!(session.context_push_count(), 1);
    assert!(app
        .with_core(|c| c.recent_context().recent_text("org.kde.kate", 1024))
        .is_empty());

    // Invalid UTF-8 surrounding_text must also clear without fabricating "" or flushing pending_turn.
    session.on_surrounding_text_bytes(Some("你好".as_bytes()), 6, 6);
    session.on_commit_state(4);
    assert_eq!(session.context_push_count(), 2);
    session.on_surrounding_text_bytes(Some(&[0xff, 0xfe, 0x80]), 2, 2);
    session.on_commit_state(5);
    assert_eq!(session.context_push_count(), 2);
    assert!(app
        .with_core(|c| c.recent_context().recent_text("org.kde.kate", 1024))
        .is_empty());

    // A genuine empty UTF-8 surrounding_text from the compositor does push and flush pending_turn.
    session.on_surrounding_text_bytes(Some(b""), 0, 0);
    session.on_commit_state(6);
    assert_eq!(session.context_push_count(), 3);
    assert!(!app
        .with_core(|c| c.recent_context().recent_text("org.kde.kate", 1024))
        .is_empty());
}

#[test]
fn optimistic_commit_enables_delete_before_without_repush_and_reset_invalidates_context() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_active_app_id("org.kde.kate");
    session.on_activate(true);
    session.on_commit_state(1);
    app.select_language(Lang::Chinese);
    assert!(app.with_core_mut(|c| c.engine(Lang::Chinese).is_some()));

    // Selection over "ABC" in "前缀ABC后缀" (bytes 6..9).
    session.on_surrounding_text("前缀ABC后缀", 9, 6);
    session.on_commit_state(2);
    assert_eq!(session.context_push_count(), 1);

    // Commit "你好" replaces [6..9] -> "前缀你好后缀" with cursor/anchor at byte 12.
    session.apply_update(&PanelUpdate {
        commit: "你好".to_string(),
        ..PanelUpdate::default()
    });

    // Follow-up delete_before = 2 without a compositor re-push deletes "你好" (6 bytes).
    sink.st.borrow_mut().deletes.clear();
    session.apply_update(&PanelUpdate {
        delete_before: 2,
        ..PanelUpdate::default()
    });
    assert_eq!(
        sink.st.borrow().deletes,
        vec![DeleteSurroundingEvent {
            index: -6,
            length: 6,
        }]
    );

    // Subsequent authoritative surrounding_text from the compositor overrides optimistic state.
    sink.st.borrow_mut().deletes.clear();
    session.on_surrounding_text("真实内容", 12, 12);
    session.on_commit_state(3);
    let pushes_before_reset = session.context_push_count();
    session.apply_update(&PanelUpdate {
        delete_before: 1,
        ..PanelUpdate::default()
    });
    assert_eq!(
        sink.st.borrow().deletes,
        vec![DeleteSurroundingEvent {
            index: -3,
            length: 3,
        }]
    );

    // on_reset() while NOT composing still invalidates pushed context so identical surrounding re-pushes.
    session.on_surrounding_text("重置后上下文", 18, 18);
    session.on_commit_state(4);
    assert_eq!(session.context_push_count(), pushes_before_reset + 1);
    session.on_reset();
    session.on_surrounding_text("重置后上下文", 18, 18);
    session.on_commit_state(5);
    assert_eq!(session.context_push_count(), pushes_before_reset + 2);

    // Intra-character mid-UTF-8 selection (1..2 inside "你") must not collapse to selection=false.
    session.on_surrounding_text("你好", 1, 2);
    session.on_commit_state(6);
    let after_intra_sel = session.context_push_count();
    // Sending cursor=0, anchor=0 (no selection) is a distinct context and therefore pushes again.
    session.on_surrounding_text("你好", 0, 0);
    session.on_commit_state(7);
    assert_eq!(session.context_push_count(), after_intra_sel + 1);

    // Equal mid-UTF-8 offsets (1, 1) in "你好" mean no selection: optimistic commit must insert at
    // floor_char_boundary (0) without erasing "你", leaving "A你好" (not "A好").
    session.on_surrounding_text("你好", 1, 1);
    session.apply_update(&PanelUpdate {
        commit: "A".to_string(),
        ..PanelUpdate::default()
    });
    session.on_commit_state(8);
    let after_mid_insert = session.context_push_count();
    // Confirm optimistic cache equals ("A", "你好", false) via deduplication against real event.
    session.on_surrounding_text("A你好", 1, 1);
    session.on_commit_state(9);
    assert_eq!(session.context_push_count(), after_mid_insert);

    // Follow-up delete_before = 1 removes only "A" (1 byte).
    sink.st.borrow_mut().deletes.clear();
    session.apply_update(&PanelUpdate {
        delete_before: 1,
        ..PanelUpdate::default()
    });
    assert_eq!(
        sink.st.borrow().deletes,
        vec![DeleteSurroundingEvent {
            index: -1,
            length: 1,
        }]
    );

    // Equal mid-UTF-8 offsets (4, 4) inside "好" in "你好": commit "B" inserts at byte 3 -> "你B好".
    session.on_surrounding_text("你好", 4, 4);
    session.apply_update(&PanelUpdate {
        commit: "B".to_string(),
        ..PanelUpdate::default()
    });
    session.on_commit_state(10);
    let after_second_mid_insert = session.context_push_count();
    session.on_surrounding_text("你B好", 4, 4);
    session.on_commit_state(11);
    assert_eq!(session.context_push_count(), after_second_mid_insert);
    sink.st.borrow_mut().deletes.clear();
    session.apply_update(&PanelUpdate {
        delete_before: 2,
        ..PanelUpdate::default()
    });
    assert_eq!(
        sink.st.borrow().deletes,
        vec![DeleteSurroundingEvent {
            index: -4,
            length: 4,
        }]
    );
}

#[test]
fn ctrl_backspace_respects_selection_and_repeat_invalidates_pushed_context() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_active_app_id("org.kde.kate");
    session.set_repeat_info(20, 400);
    session.on_activate(true);
    session.on_commit_state(1);
    app.select_language(Lang::Japanese);

    let tap = |t: u32, kc: u32, sym: u32| {
        session.on_key(t, kc, sym, 0, wayland::KEY_STATE_PRESSED, true);
        session.on_key(t + 5, kc, sym, 0, wayland::KEY_STATE_RELEASED, true);
    };
    // Type "nihon" + Space + Return to commit a Japanese phrase and arm undo_snapshot.
    for (i, (kc, sym)) in [
        (49, b'n' as u32),
        (23, b'i' as u32),
        (35, b'h' as u32),
        (24, b'o' as u32),
        (49, b'n' as u32),
        (57, keysym::SPACE),
        (28, keysym::RETURN),
    ]
    .into_iter()
    .enumerate()
    {
        tap(10 + (i as u32) * 20, kc, sym);
    }
    let committed = sink
        .st
        .borrow()
        .commits
        .last()
        .map(|(_, s)| s.clone())
        .unwrap_or_default();
    assert!(!committed.is_empty());

    // Selection over the committed word with anchor < cursor: before is only "あ" (min(cursor, anchor)),
    // so Ctrl+BackSpace must NOT mistakenly match committed text and trigger undo.
    let surrounding = format!("あ{committed}え");
    let anchor = "あ".len() as u32;
    let cursor = ("あ".len() + committed.len()) as u32;
    session.on_surrounding_text(&surrounding, cursor, anchor);
    session.on_commit_state(2);
    sink.st.borrow_mut().deletes.clear();
    sink.st.borrow_mut().forwarded_keys.clear();

    let k_bs = 14;
    session.on_key(
        200,
        k_bs,
        keysym::BACK_SPACE,
        modifier::CTRL,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        210,
        k_bs,
        keysym::BACK_SPACE,
        modifier::CTRL,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(sink.st.borrow().deletes.is_empty());
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);

    // Without selection (cursor == anchor after committed), Ctrl+BackSpace DOES trigger undo and
    // deletes the committed bytes.
    session.on_surrounding_text(&surrounding, cursor, cursor);
    session.on_commit_state(3);
    sink.st.borrow_mut().deletes.clear();
    sink.st.borrow_mut().forwarded_keys.clear();
    session.on_key(
        220,
        k_bs,
        keysym::BACK_SPACE,
        modifier::CTRL,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    assert_eq!(
        sink.st.borrow().deletes,
        vec![DeleteSurroundingEvent {
            index: -(committed.len() as i32),
            length: committed.len() as u32,
        }]
    );
    assert!(sink.st.borrow().forwarded_keys.is_empty());

    // Repeat tick on Ctrl+BackSpace also invalidates pushed context.
    session.on_repeat_timer_tick();
    session.on_key(
        240,
        k_bs,
        keysym::BACK_SPACE,
        modifier::CTRL,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    // Cancel restored composition and verify re-sending identical surrounding pushes again.
    tap(260, 1, keysym::ESCAPE);
    session.on_surrounding_text("テスト", 9, 9);
    session.on_commit_state(4);
    let pushes_before_repeat = session.context_push_count();
    session.on_key(280, 30, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_repeat_timer_tick();
    session.on_key(300, 30, b'a' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    tap(320, 1, keysym::ESCAPE);
    session.on_surrounding_text("テスト", 9, 9);
    session.on_commit_state(5);
    assert_eq!(session.context_push_count(), pushes_before_repeat + 1);
}

#[test]
fn password_and_sensitive_content_type_lock_down_before_commit_state() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_active_app_id("org.kde.kate");
    session.on_activate(true);
    session.on_commit_state(1);
    app.select_language(Lang::Chinese);

    session.on_surrounding_text("普通文本", 12, 12);
    session.on_commit_state(2);
    let pushes_before_pwd = session.context_push_count();

    // Password content_type MUST lock down immediately before commit_state arrives.
    session.on_content_type(0, wayland::CONTENT_PURPOSE_PASSWORD);
    assert!(session.content_policy().bypass_ime);
    assert_eq!(app.with_core(|c| c.field()), Field::Password);
    assert!(!app.with_core(|c| c.field_learning()));
    assert!(app.with_core(|c| c.active_scope()).is_empty());

    // Keys arriving before commit_state must bypass IME and never leak into RecentContext.
    sink.st.borrow_mut().forwarded_keys.clear();
    session.on_key(100, 30, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(110, 30, b'a' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    session.on_surrounding_text("secret-password", 15, 15);
    assert_eq!(session.context_push_count(), pushes_before_pwd);

    // Relaxing back to normal (0, 0) waits for commit_state (fail-closed).
    session.on_content_type(0, 0);
    assert!(session.content_policy().bypass_ime);
    assert_eq!(app.with_core(|c| c.field()), Field::Password);
    session.on_commit_state(3);
    assert!(!session.content_policy().bypass_ime);
    assert_eq!(app.with_core(|c| c.field()), Field::Text);
    assert!(app.with_core(|c| c.field_learning()));

    // SENSITIVE_DATA disables learning immediately before commit_state without bypassing IME.
    session.on_content_type(wayland::CONTENT_HINT_SENSITIVE_DATA, 0);
    assert!(!session.content_policy().bypass_ime);
    assert_eq!(app.with_core(|c| c.field()), Field::Text);
    assert!(!app.with_core(|c| c.field_learning()));
    assert!(app.with_core(|c| c.active_scope()).is_empty());
}

#[test]
fn late_app_id_settlement_preserves_sensitive_and_password_policy() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let now = Rc::new(RefCell::new(Instant::now()));
    let clock = {
        let now_c = now.clone();
        Rc::new(move || *now_c.borrow())
    };
    let session = WaylandImSession::new(
        app.clone(),
        Rc::downgrade(&(sink.clone() as Rc<dyn WaylandContextSink>)),
        Some(clock),
    );

    // 1. SENSITIVE_DATA + late app_id settlement within LATE_APP_ID_GRACE.
    session.on_activate(false);
    session.on_content_type(wayland::CONTENT_HINT_SENSITIVE_DATA, 0);
    session.on_commit_state(1);
    assert_eq!(app.with_core(|c| c.field()), Field::Text);
    assert!(!app.with_core(|c| c.field_learning()));
    assert!(app.with_core(|c| c.active_scope()).is_empty());

    *now.borrow_mut() += Duration::from_millis(50);
    session.set_active_app_id("firefox");
    assert_eq!(app.with_core(|c| c.field()), Field::Text);
    assert!(!app.with_core(|c| c.field_learning()));
    assert!(app.with_core(|c| c.active_scope()).is_empty());
    session.on_deactivate();

    // 2. SENSITIVE_DATA + late app_id settlement AFTER LATE_APP_ID_GRACE (late_initial_settle == false).
    session.on_activate(false);
    session.on_content_type(wayland::CONTENT_HINT_SENSITIVE_DATA, 0);
    session.on_commit_state(2);
    *now.borrow_mut() += Duration::from_millis(500);
    session.set_active_app_id("org.mozilla.firefox");
    assert_eq!(app.with_core(|c| c.field()), Field::Text);
    assert!(!app.with_core(|c| c.field_learning()));
    assert!(app.with_core(|c| c.active_scope()).is_empty());
    session.on_deactivate();

    // 3. PASSWORD + late app_id settlement within LATE_APP_ID_GRACE.
    session.on_activate(false);
    session.on_content_type(0, wayland::CONTENT_PURPOSE_PASSWORD);
    session.on_commit_state(3);
    assert!(session.content_policy().bypass_ime);
    assert_eq!(app.with_core(|c| c.field()), Field::Password);
    assert!(!app.with_core(|c| c.field_learning()));
    assert!(app.with_core(|c| c.active_scope()).is_empty());

    *now.borrow_mut() += Duration::from_millis(50);
    session.set_active_app_id("org.keepassxc.KeePassXC");
    assert!(session.content_policy().bypass_ime);
    assert_eq!(app.with_core(|c| c.field()), Field::Password);
    assert!(!app.with_core(|c| c.field_learning()));
    assert!(app.with_core(|c| c.active_scope()).is_empty());
    sink.st.borrow_mut().forwarded_keys.clear();
    session.on_key(100, 30, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(110, 30, b'a' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(app.with_core(|c| c.recent_context().is_empty()));
    session.on_deactivate();

    // 4. PASSWORD + late app_id settlement AFTER LATE_APP_ID_GRACE (late_initial_settle == false).
    session.on_activate(false);
    session.on_content_type(0, wayland::CONTENT_PURPOSE_PASSWORD);
    session.on_commit_state(4);
    *now.borrow_mut() += Duration::from_millis(500);
    session.set_active_app_id("firefox");
    assert!(session.content_policy().bypass_ime);
    assert_eq!(app.with_core(|c| c.field()), Field::Password);
    assert!(!app.with_core(|c| c.field_learning()));
    assert!(app.with_core(|c| c.active_scope()).is_empty());
    sink.st.borrow_mut().forwarded_keys.clear();
    session.on_key(200, 30, b'a' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(210, 30, b'a' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert_eq!(sink.st.borrow().forwarded_keys.len(), 2);
    assert!(app.with_core_mut(|c| c.preedit().is_empty()));
    assert!(app.with_core(|c| c.recent_context().is_empty()));
    session.on_deactivate();
}

#[test]
fn cancel_composition_preserves_surrounding_for_language_switch() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockWaylandSink::new();
    let session = new_session(&app, &sink);

    session.set_active_app_id("org.kde.kate");
    session.on_activate(true);
    session.on_commit_state(1);
    assert!(app.with_core_mut(|c| c.engine(Lang::Chinese).is_some()));
    assert!(app.with_core_mut(|c| c.engine(Lang::Japanese).is_some()));
    app.with_core_mut(|c| {
        let mut s = c.settings().clone();
        s.languages = vec![Lang::Japanese, Lang::Chinese];
        c.set_settings(s);
    });
    app.select_language(Lang::Chinese);

    session.on_surrounding_text("未変更の文脈", 18, 18);
    session.on_commit_state(2);
    assert_eq!(session.context_push_count(), 1);

    let (k_n, k_esc, k_space) = (49, 1, 57);
    session.on_key(100, k_n, b'n' as u32, 0, wayland::KEY_STATE_PRESSED, true);
    session.on_key(110, k_n, b'n' as u32, 0, wayland::KEY_STATE_RELEASED, true);
    assert!(app.with_core_mut(|c| c.running(Lang::Chinese).unwrap().composing()));
    session.on_key(
        120,
        k_esc,
        keysym::ESCAPE,
        0,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        130,
        k_esc,
        keysym::ESCAPE,
        0,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert!(!app.with_core_mut(|c| c.running(Lang::Chinese).unwrap().composing()));
    assert!(sink.st.borrow().commits.is_empty());

    session.on_key(
        140,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_PRESSED,
        true,
    );
    session.on_key(
        150,
        k_space,
        keysym::SPACE,
        modifier::SUPER,
        wayland::KEY_STATE_RELEASED,
        true,
    );
    assert_eq!(app.with_core(|c| c.language()), Lang::Japanese);
    assert_eq!(session.context_push_count(), 2);
}

#[test]
fn popup_controller_expanded_mode_navigation_paging_and_auto_collapse() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let popup = PopupController::new(Some(app.clone()), ptr::null_mut(), ptr::null_mut());
    app.set_popup_controller(Some(popup.clone()));

    struct PopupForwardSink {
        app: Rc<SebTypeApp>,
        popup: Rc<PopupController>,
        commits: RefCell<Vec<String>>,
    }
    impl FrontendSink for PopupForwardSink {
        fn apply_update(&self, u: &PanelUpdate) {
            if !u.commit.is_empty() {
                self.commits.borrow_mut().push(u.commit.clone());
            }
            if u.hold_panel {
                return;
            }
            let (lang, alt, icon) = self
                .app
                .with_core_mut(|c| (c.language(), c.alternate(), c.icon()));
            self.popup.show_update(
                PopupBackend::Wayland,
                u,
                lang,
                self.app.ui_language(),
                alt,
                &icon,
                CaretRect::default(),
            );
        }
    }

    let sink = Rc::new(PopupForwardSink {
        app: app.clone(),
        popup: popup.clone(),
        commits: RefCell::new(Vec::new()),
    });
    let fe: Rc<dyn FrontendSink> = sink.clone();
    app.set_active_frontend(&fe);
    app.select_language(Lang::Chinese);

    for sym in [b's' as u32, b'h' as u32, b'i' as u32] {
        assert!(app.process_key(&Key::new(sym, 0, false), Some(&fe)));
        app.process_key(&Key::new(sym, 0, true), Some(&fe));
    }
    assert!(!popup.is_expanded());
    let collapsed_layout = popup.with_renderer(|r| r.last_layout().clone());
    assert!(!collapsed_layout.expand_box.is_empty());
    assert!(collapsed_layout.has_next);
    let collapsed_width = collapsed_layout.width;

    // 1. Click ⌄ to expand -> exact same width, multi-row grid, active row 0 labeled 1..N.
    popup.handle_click(
        (collapsed_layout.expand_box.l + collapsed_layout.expand_box.r) * 0.5,
        (collapsed_layout.expand_box.t + collapsed_layout.expand_box.b) * 0.5,
    );
    assert!(popup.is_expanded());
    let exp0 = popup.with_renderer(|r| r.last_layout().clone());
    assert_float_eq(exp0.width, collapsed_width);
    assert!(exp0.height > collapsed_layout.height);
    assert!(exp0.rows.len() >= 2);
    assert_eq!(exp0.active_row, 0);
    assert_eq!(exp0.cells[0].label, "1.");
    assert!(exp0.cells[exp0.rows[1].start as usize].label.is_empty());

    // 2. Press Down -> active row moves to row 1.
    assert!(app.process_key(&Key::new(keysym::DOWN, 0, false), Some(&fe)));
    assert!(app.process_key(&Key::new(keysym::DOWN, 0, true), Some(&fe)));
    assert!(popup.is_expanded());
    let exp_after_down = popup.with_renderer(|r| r.last_layout().clone());
    assert_eq!(exp_after_down.active_row, 1);
    assert_eq!(
        exp_after_down.cells[exp_after_down.rows[1].start as usize].label,
        "1."
    );
    assert!(exp_after_down.cells[0].label.is_empty());

    // 3. Page forward via PageDown and back via scroll wheel up.
    if exp_after_down.has_next {
        let first_page0 = exp_after_down.cells[0].text.clone();
        assert!(app.process_key(&Key::new(keysym::PAGE_DOWN, 0, false), Some(&fe)));
        assert!(app.process_key(&Key::new(keysym::PAGE_DOWN, 0, true), Some(&fe)));
        assert!(popup.is_expanded());
        let exp_page1 = popup.with_renderer(|r| r.last_layout().clone());
        assert!(exp_page1.has_prev);
        assert_ne!(exp_page1.cells[0].text, first_page0);

        popup.handle_scroll(false);
        assert!(popup.is_expanded());
        let back_layout = popup.with_renderer(|r| r.last_layout().clone());
        assert!(!back_layout.has_prev);
        assert_eq!(back_layout.cells[0].text, first_page0);
    }

    // 4. Press Down to row 1, then press '2' -> commits 2nd candidate on row 1 and auto-collapses!
    assert!(app.process_key(&Key::new(keysym::DOWN, 0, false), Some(&fe)));
    assert!(app.process_key(&Key::new(keysym::DOWN, 0, true), Some(&fe)));
    let exp_before_digit = popup.with_renderer(|r| r.last_layout().clone());
    assert!(exp_before_digit.rows[1].end - exp_before_digit.rows[1].start >= 2);
    let expected_pick = exp_before_digit.cells[(exp_before_digit.rows[1].start + 1) as usize]
        .text
        .clone();
    assert!(app.process_key(&Key::new(b'2' as u32, 0, false), Some(&fe)));
    assert!(app.process_key(&Key::new(b'2' as u32, 0, true), Some(&fe)));
    assert!(!popup.is_expanded());
    assert_eq!(sink.commits.borrow().len(), 1);
    assert_eq!(sink.commits.borrow().last().unwrap(), &expected_pick);

    // 5. Re-type "shi", expand, press Esc -> collapses without cancelling composition!
    for sym in [b's' as u32, b'h' as u32, b'i' as u32] {
        app.process_key(&Key::new(sym, 0, false), Some(&fe));
        app.process_key(&Key::new(sym, 0, true), Some(&fe));
    }
    let col2 = popup.with_renderer(|r| r.last_layout().clone());
    popup.handle_click(
        (col2.expand_box.l + col2.expand_box.r) * 0.5,
        (col2.expand_box.t + col2.expand_box.b) * 0.5,
    );
    assert!(popup.is_expanded());
    assert!(app.process_key(&Key::new(keysym::ESCAPE, 0, false), Some(&fe)));
    assert!(app.process_key(&Key::new(keysym::ESCAPE, 0, true), Some(&fe)));
    assert!(!popup.is_expanded());
    assert!(app.with_core_mut(|c| c.running(Lang::Chinese).unwrap().composing()));

    // 6. Expand again, then type a letter ('j') -> auto-collapses and appends 'j' to preedit!
    let col3 = popup.with_renderer(|r| r.last_layout().clone());
    popup.handle_click(
        (col3.expand_box.l + col3.expand_box.r) * 0.5,
        (col3.expand_box.t + col3.expand_box.b) * 0.5,
    );
    assert!(popup.is_expanded());
    assert!(app.process_key(&Key::new(b'j' as u32, 0, false), Some(&fe)));
    app.process_key(&Key::new(b'j' as u32, 0, true), Some(&fe));
    assert!(!popup.is_expanded());
    assert!(app.with_core_mut(|c| c.preedit().text().contains('j')));

    // 7. Expand again, then focusApp() -> auto-collapses cleanly.
    let col4 = popup.with_renderer(|r| r.last_layout().clone());
    if !col4.expand_box.is_empty() {
        popup.handle_click(
            (col4.expand_box.l + col4.expand_box.r) * 0.5,
            (col4.expand_box.t + col4.expand_box.b) * 0.5,
        );
        assert!(popup.is_expanded());
        app.focus_app("org.kde.konsole", false);
        assert!(!popup.is_expanded());
    }

    // 8. PC Japanese: highlightCandidate() preserves highlight on collapse, out-of-range
    // selectExpandedCandidate() is a safe no-op, and valid selectExpandedCandidate() commits.
    app.with_core_mut(|c| {
        let mut s = c.settings().clone();
        s.languages = vec![Lang::Japanese, Lang::Chinese, Lang::English];
        c.set_settings(s);
    });
    app.select_language(Lang::Japanese);
    assert!(app.with_core_mut(|c| c.engine(Lang::Japanese).is_some()));
    for sym in [
        b'k' as u32,
        b'a' as u32,
        b'n' as u32,
        b'j' as u32,
        b'i' as u32,
    ] {
        app.process_key(&Key::new(sym, 0, false), Some(&fe));
        app.process_key(&Key::new(sym, 0, true), Some(&fe));
    }
    for _ in 0..2 {
        app.process_key(&Key::new(keysym::SPACE, 0, false), Some(&fe));
        app.process_key(&Key::new(keysym::SPACE, 0, true), Some(&fe));
    }
    let (ja_cands, _ja_has_more) = app.with_core_mut(|c| c.candidate_window(0, 20));
    assert!(ja_cands.len() >= 3);
    app.with_core_mut(|c| c.highlight_candidate(2));
    assert_eq!(app.with_core_mut(|c| c.highlighted()), 2);

    let commits_before = sink.commits.borrow().len();
    app.with_core_mut(|c| c.select_expanded_candidate(9999));
    app.update(Some(&fe), false);
    assert_eq!(sink.commits.borrow().len(), commits_before);
    assert!(app.with_core_mut(|c| c.running(Lang::Japanese).unwrap().composing()));

    app.with_core_mut(|c| c.select_expanded_candidate(2));
    app.update(Some(&fe), false);
    assert_eq!(sink.commits.borrow().len(), commits_before + 1);
    assert_eq!(sink.commits.borrow().last().unwrap(), &ja_cands[2].text);
    assert!(!app.with_core_mut(|c| c.running(Lang::Japanese).unwrap().composing()));
}

#[cfg(has_system_libs)]
mod display_source_tests {
    use std::ffi::{c_int, c_void};
    use std::ptr;
    use std::rc::Rc;
    use std::thread;

    use sebtype_linux_im::ffi::libc_sys;
    use sebtype_linux_im::ffi::systemd::{
        sd_event, sd_event_add_time, sd_event_exit, sd_event_loop, sd_event_new, sd_event_now,
        sd_event_source, sd_event_source_set_enabled, sd_event_source_set_time,
        sd_event_source_unref, sd_event_unref, SD_EVENT_ONESHOT,
    };
    use sebtype_linux_im::ffi::wayland as wl;
    use sebtype_linux_im::wayland_im::WaylandDisplaySource;

    #[test]
    fn display_source_repeated_prepare_across_non_wayland_wakeups_does_not_deadlock() {
        let mut fds = [-1i32; 2];
        // SAFETY: `fds` is a writable 2-element array for `socketpair(2)`.
        let sp_rc = unsafe {
            libc_sys::socketpair(
                libc_sys::AF_UNIX,
                libc_sys::SOCK_STREAM | libc_sys::SOCK_NONBLOCK | libc_sys::SOCK_CLOEXEC,
                0,
                fds.as_mut_ptr(),
            )
        };
        assert_eq!(sp_rc, 0);

        // SAFETY: `fds[0]` is a valid connected socket fd; ownership transfers to `wl_display`.
        let display = unsafe { wl::wl_display_connect_to_fd(fds[0]) };
        assert!(!display.is_null());

        let mut event: *mut sd_event = ptr::null_mut();
        // SAFETY: `event` receives a newly allocated `sd_event` loop unreffed before test exit.
        assert!(unsafe { sd_event_new(&mut event) } >= 0);

        struct State {
            event: *mut sd_event,
            peer_fd: i32,
            ticks: i32,
            disconnected: bool,
            timer: *mut sd_event_source,
        }
        let mut st = Box::new(State {
            event,
            peer_fd: fds[1],
            ticks: 0,
            disconnected: false,
            timer: ptr::null_mut(),
        });

        let source = Rc::new(WaylandDisplaySource::new());
        let st_ptr = (&mut *st as *mut State) as usize;
        assert!(source.attach(
            event,
            display,
            Rc::new(move || {
                // SAFETY: `st` lives on the test stack until after `sd_event_loop` returns.
                unsafe {
                    let s = &mut *(st_ptr as *mut State);
                    s.disconnected = true;
                    sd_event_exit(s.event, 0);
                }
            })
        ));

        unsafe extern "C" fn on_tick(
            src: *mut sd_event_source,
            _usec: u64,
            userdata: *mut c_void,
        ) -> c_int {
            let s = &mut *(userdata as *mut State);
            s.ticks += 1;
            if s.ticks < 6 {
                let mut t: u64 = 0;
                sd_event_now(s.event, libc_sys::CLOCK_MONOTONIC, &mut t);
                sd_event_source_set_time(src, t + 2_000);
                sd_event_source_set_enabled(src, SD_EVENT_ONESHOT);
                return 0;
            }
            if s.ticks == 6 {
                let msg: [u32; 3] = [1, (12 << 16) | 1, 99];
                let _ = libc_sys::write(
                    s.peer_fd,
                    msg.as_ptr() as *const c_void,
                    std::mem::size_of_val(&msg),
                );
                let mut t: u64 = 0;
                sd_event_now(s.event, libc_sys::CLOCK_MONOTONIC, &mut t);
                sd_event_source_set_time(src, t + 5_000);
                sd_event_source_set_enabled(src, SD_EVENT_ONESHOT);
                return 0;
            }
            libc_sys::close(s.peer_fd);
            s.peer_fd = -1;
            0
        }

        unsafe extern "C" fn on_watchdog(
            _src: *mut sd_event_source,
            _usec: u64,
            userdata: *mut c_void,
        ) -> c_int {
            sd_event_exit(userdata as *mut sd_event, 1);
            0
        }

        let mut watchdog: *mut sd_event_source = ptr::null_mut();
        // SAFETY: `event` and `st` remain live until after `sd_event_loop` exits and timers are unreffed.
        unsafe {
            let mut now: u64 = 0;
            sd_event_now(event, libc_sys::CLOCK_MONOTONIC, &mut now);
            sd_event_add_time(
                event,
                &mut st.timer,
                libc_sys::CLOCK_MONOTONIC,
                now + 2_000,
                1_000,
                Some(on_tick),
                (&mut *st as *mut State) as *mut c_void,
            );
            sd_event_add_time(
                event,
                &mut watchdog,
                libc_sys::CLOCK_MONOTONIC,
                now + 2_000_000,
                1_000,
                Some(on_watchdog),
                event as *mut c_void,
            );
        }

        // SAFETY: Runs the live `sd_event` loop with all callbacks and state pinned on this thread.
        let rc = unsafe { sd_event_loop(event) };
        assert_eq!(rc, 0);
        assert!(st.ticks >= 6);
        assert!(st.disconnected);

        source.detach();
        // SAFETY: Releases each owned timer, socket fd, `wl_display`, and `sd_event` once.
        unsafe {
            if !st.timer.is_null() {
                sd_event_source_unref(st.timer);
            }
            if !watchdog.is_null() {
                sd_event_source_unref(watchdog);
            }
            if st.peer_fd >= 0 {
                libc_sys::close(st.peer_fd);
            }
            wl::wl_display_disconnect(display);
            sd_event_unref(event);
        }
    }

    #[test]
    fn display_source_sync_while_read_prepared_completes_and_times_out_without_deadlock() {
        let mut fds = [-1i32; 2];
        // SAFETY: `fds` is a writable 2-element array for `socketpair(2)`.
        let sp_rc = unsafe {
            libc_sys::socketpair(
                libc_sys::AF_UNIX,
                libc_sys::SOCK_STREAM | libc_sys::SOCK_NONBLOCK | libc_sys::SOCK_CLOEXEC,
                0,
                fds.as_mut_ptr(),
            )
        };
        assert_eq!(sp_rc, 0);

        // SAFETY: `fds[0]` is a valid connected socket fd; ownership transfers to `wl_display`.
        let display = unsafe { wl::wl_display_connect_to_fd(fds[0]) };
        assert!(!display.is_null());

        let mut event: *mut sd_event = ptr::null_mut();
        // SAFETY: `event` receives a newly allocated `sd_event` loop unreffed before test exit.
        assert!(unsafe { sd_event_new(&mut event) } >= 0);

        let disconnected = Rc::new(std::cell::Cell::new(false));
        let source = Rc::new(WaylandDisplaySource::new());
        {
            let disc = disconnected.clone();
            let ev_addr = event as usize;
            assert!(source.attach(
                event,
                display,
                Rc::new(move || {
                    disc.set(true);
                    // SAFETY: `event` remains live until after `sd_event_loop` returns.
                    unsafe {
                        sd_event_exit(ev_addr as *mut sd_event, 0);
                    }
                })
            ));
        }

        let peer_fd = fds[1];
        let peer = thread::spawn(move || {
            let mut req = [0u32; 3];
            let req_bytes = std::mem::size_of_val(&req);
            let mut got = 0usize;
            while got < req_bytes {
                let mut pfd = libc_sys::pollfd {
                    fd: peer_fd,
                    events: libc_sys::POLLIN,
                    revents: 0,
                };
                // SAFETY: `pfd` is a valid stack-allocated `pollfd` for `peer_fd`.
                if unsafe { libc_sys::poll(&mut pfd, 1, 1000) } <= 0 {
                    return;
                }
                // SAFETY: `got < req_bytes`, so the destination slice is within `req`.
                let r = unsafe {
                    libc_sys::read(
                        peer_fd,
                        (req.as_mut_ptr() as *mut u8).add(got) as *mut c_void,
                        req_bytes - got,
                    )
                };
                if r <= 0 {
                    return;
                }
                got += r as usize;
            }
            let cb_id = req[2];
            let reply: [u32; 6] = [cb_id, 12 << 16, 1, 1, (12 << 16) | 1, cb_id];
            // SAFETY: `reply` is a valid stack buffer of `size_of_val(&reply)` bytes.
            let _ = unsafe {
                libc_sys::write(
                    peer_fd,
                    reply.as_ptr() as *const c_void,
                    std::mem::size_of_val(&reply),
                )
            };
        });

        struct SyncTestState {
            event: *mut sd_event,
            source: Rc<WaylandDisplaySource>,
            was_prepared_before_sync: bool,
            first_sync_ok: bool,
            second_sync_ok: bool,
        }

        let mut st = Box::new(SyncTestState {
            event,
            source: source.clone(),
            was_prepared_before_sync: false,
            first_sync_ok: false,
            second_sync_ok: true,
        });

        unsafe extern "C" fn on_sync_timer(
            _src: *mut sd_event_source,
            _usec: u64,
            userdata: *mut c_void,
        ) -> c_int {
            let s = &mut *(userdata as *mut SyncTestState);
            s.was_prepared_before_sync = s.source.read_prepared();
            s.first_sync_ok = s.source.sync(500);
            s.second_sync_ok = s.source.sync(15);
            sd_event_exit(s.event, 0);
            0
        }

        let mut timer: *mut sd_event_source = ptr::null_mut();
        // SAFETY: `event` and `st` remain live until after `sd_event_loop` exits and `timer` is unreffed.
        unsafe {
            let mut now: u64 = 0;
            sd_event_now(event, libc_sys::CLOCK_MONOTONIC, &mut now);
            sd_event_add_time(
                event,
                &mut timer,
                libc_sys::CLOCK_MONOTONIC,
                now + 5_000,
                1_000,
                Some(on_sync_timer),
                (&mut *st as *mut SyncTestState) as *mut c_void,
            );
        }

        // SAFETY: Runs the live `sd_event` loop with all callbacks and state pinned on this thread.
        assert_eq!(unsafe { sd_event_loop(event) }, 0);
        peer.join().unwrap();

        assert!(st.was_prepared_before_sync);
        assert!(st.first_sync_ok);
        assert!(!st.second_sync_ok);
        assert!(!disconnected.get());
        assert!(source.attached());

        source.detach();
        // SAFETY: Releases each owned timer, socket fd, `wl_display`, and `sd_event` once.
        unsafe {
            if !timer.is_null() {
                sd_event_source_unref(timer);
            }
            libc_sys::close(fds[1]);
            wl::wl_display_disconnect(display);
            sd_event_unref(event);
        }
    }
}
