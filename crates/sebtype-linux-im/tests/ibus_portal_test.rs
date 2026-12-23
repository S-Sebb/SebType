// Unit tests for SebType's Apache-2.0 IBus Portal protocol helpers. Apache-2.0, SebType.
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

use sebtype_core::{modifier, Field, Lang, Preedit, Segment};
use sebtype_linux_im::app::{AppOptions, SebTypeApp};
use sebtype_linux_im::ibus_portal::{ibus, IbusContext, IbusPortal};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScopedTempDir {
    path: PathBuf,
}

impl ScopedTempDir {
    fn new(prefix: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("sebtype-{prefix}-{}-{seq}", std::process::id()));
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

#[test]
fn key_modifier_and_release_translation() {
    let press = ibus::key_from_ibus(0x20, ibus::SUPER_MASK);
    assert_eq!(press.sym, 0x20);
    assert_eq!(press.mods, modifier::SUPER);
    assert!(!press.release);

    // X11/Qt Mod4Mask also maps to modifier::SUPER.
    let mod4_press = ibus::key_from_ibus(0x20, ibus::MOD4_MASK);
    assert_eq!(mod4_press.mods, modifier::SUPER);

    let chord = ibus::key_from_ibus(
        b'f' as u32,
        ibus::SHIFT_MASK
            | ibus::LOCK_MASK
            | ibus::CONTROL_MASK
            | ibus::MOD1_MASK
            | ibus::BUTTON_MASK
            | ibus::RELEASE_MASK,
    );
    assert_eq!(chord.sym, b'f' as u32);
    assert_eq!(
        chord.mods,
        modifier::SHIFT | modifier::LOCK | modifier::CTRL | modifier::ALT | modifier::NO_TAP
    );
    assert!(chord.release);
}

#[test]
fn content_type_password_and_incognito_policies() {
    let normal = ibus::ContentPolicy {
        bypass_ime: false,
        field: Field::Text,
        learning: true,
    };
    let password = ibus::ContentPolicy {
        bypass_ime: true,
        field: Field::Password,
        learning: false,
    };
    let private = ibus::ContentPolicy {
        bypass_ime: false,
        field: Field::Text,
        learning: false,
    };

    // Normal text field
    assert_eq!(ibus::content_policy_from_ibus(0, 0), normal);
    // URL (5), Email (6), Uppercase words (1<<5), Uppercase sentences (1<<6) must NOT bypass IME or disable learning.
    assert_eq!(ibus::content_policy_from_ibus(5, 0), normal);
    assert_eq!(ibus::content_policy_from_ibus(6, 0), normal);
    assert_eq!(ibus::content_policy_from_ibus(0, 1u32 << 5), normal);
    assert_eq!(ibus::content_policy_from_ibus(0, 1u32 << 6), normal);

    // Password (8), PIN (9), and HIDDEN_TEXT (1<<12) bypass IME completely.
    assert_eq!(
        ibus::content_policy_from_ibus(ibus::PURPOSE_PASSWORD, 0),
        password
    );
    assert_eq!(
        ibus::content_policy_from_ibus(ibus::PURPOSE_PIN, 0),
        password
    );
    assert_eq!(
        ibus::content_policy_from_ibus(0, ibus::HINT_HIDDEN_TEXT),
        password
    );

    // PRIVATE (1<<11) keeps IME active while disabling learning.
    assert_eq!(
        ibus::content_policy_from_ibus(0, ibus::HINT_PRIVATE),
        private
    );
    // Password takes precedence over PRIVATE.
    assert_eq!(
        ibus::content_policy_from_ibus(ibus::PURPOSE_PASSWORD, ibus::HINT_PRIVATE),
        password
    );
}

#[test]
fn generic_client_name_classification() {
    assert!(ibus::is_generic_client_name(""));
    assert!(ibus::is_generic_client_name("(null)"));
    assert!(ibus::is_generic_client_name("QIBusInputContext"));
    assert!(ibus::is_generic_client_name("gtk-im"));
    assert!(ibus::is_generic_client_name("gtk3-im"));
    assert!(ibus::is_generic_client_name("gtk4-im"));
    assert!(ibus::is_generic_client_name("gtk3-im:"));
    assert!(ibus::is_generic_client_name("gtk3-im:(null)"));
    assert!(ibus::is_generic_client_name("gtk-im:fake"));
    assert!(!ibus::is_generic_client_name("wechat"));
    assert!(!ibus::is_generic_client_name("firefox"));
    assert!(!ibus::is_generic_client_name("onlyoffice"));
    assert!(!ibus::is_generic_client_name("gtk3-im:qq"));
    assert_eq!(ibus::normalize_client_name("gtk3-im:qq"), "qq");
    assert_eq!(ibus::normalize_client_name("gtk-im:electron"), "electron");
    assert_eq!(ibus::normalize_client_name("gtk4-im:gedit"), "gedit");
    assert_eq!(ibus::normalize_client_name("gtk3-im:"), "");
    assert_eq!(ibus::normalize_client_name("gtk3-im:(null)"), "");
    assert_eq!(ibus::normalize_client_name("wechat"), "wechat");
}

#[test]
fn utf8_helpers_and_preedit_conversion() {
    let mixed = "a你好😀b"; // 1 + 3 + 3 + 4 + 1 = 12 bytes, 5 code points
    assert_eq!(ibus::utf8_code_point_count(mixed), 5);
    assert_eq!(ibus::utf8_byte_offset_for_code_points(mixed, 0), 0);
    assert_eq!(ibus::utf8_byte_offset_for_code_points(mixed, 1), 1);
    assert_eq!(ibus::utf8_byte_offset_for_code_points(mixed, 3), 7);
    assert_eq!(ibus::utf8_byte_offset_for_code_points(mixed, 4), 11);
    assert_eq!(ibus::utf8_byte_offset_for_code_points(mixed, 5), 12);
    assert_eq!(ibus::utf8_byte_offset_for_code_points(mixed, 99), 12);
    assert_eq!(ibus::utf8_code_points_in_prefix(mixed, 7), 3);
    assert_eq!(ibus::utf8_code_points_in_prefix(mixed, 11), 4);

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
    p.cursor = 6; // byte offset after "日本" (2 code points)

    let data = ibus::build_preedit_data(&p);
    assert!(data.visible);
    assert_eq!(data.text, "日本ご");
    assert_eq!(data.cursor_pos, 2);
    assert_eq!(data.attrs.len(), 4);
    assert_eq!(
        data.attrs[0],
        ibus::PreeditAttr {
            attr_type: ibus::ATTR_TYPE_UNDERLINE,
            value: ibus::ATTR_UNDERLINE_SINGLE,
            start: 0,
            end: 2,
        }
    );
    assert_eq!(
        data.attrs[1],
        ibus::PreeditAttr {
            attr_type: ibus::ATTR_TYPE_FOREGROUND,
            value: 0xffffff,
            start: 0,
            end: 2,
        }
    );
    assert_eq!(
        data.attrs[2],
        ibus::PreeditAttr {
            attr_type: ibus::ATTR_TYPE_BACKGROUND,
            value: 0xc2506a,
            start: 0,
            end: 2,
        }
    );
    assert_eq!(
        data.attrs[3],
        ibus::PreeditAttr {
            attr_type: ibus::ATTR_TYPE_UNDERLINE,
            value: ibus::ATTR_UNDERLINE_SINGLE,
            start: 2,
            end: 3,
        }
    );

    let empty = ibus::build_preedit_data(&Preedit::default());
    assert!(!empty.visible);
    assert!(empty.text.is_empty());
    assert_eq!(empty.cursor_pos, 0);
}

#[test]
fn extract_surrounding_context_code_point_offsets() {
    // "a你好😀b": code points 0:'a', 1:'你', 2:'好', 3:'😀', 4:'b'
    let mixed = "a你好😀b";
    let idle = ibus::extract_surrounding_context(mixed, 4, 4);
    assert_eq!(idle.before, "a你好😀");
    assert_eq!(idle.after, "b");
    assert!(!idle.selection);

    // Backward selection from cp 4 to cp 1 ("你好😀" selected).
    let sel = ibus::extract_surrounding_context(mixed, 1, 4);
    assert_eq!(sel.before, "a");
    assert_eq!(sel.after, "b");
    assert!(sel.selection);
}

#[test]
fn trusted_scope_and_hybrid_surrounding_text() {
    let tmp = ScopedTempDir::new("ibus-test");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let zh_dict = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/chinese/zh.dict");
    link_or_copy(&zh_dict, &data_dir.join("zh.dict"));

    assert_eq!(ibus::scope_from_authenticated_pid(4242), "ibus-pid:4242");
    assert!(ibus::scope_from_authenticated_pid(0).is_empty());
    assert!(ibus::scope_from_authenticated_pid(-1).is_empty());

    let opts = AppOptions {
        headless: true,
        config_dir: tmp.path().join("cfg").to_string_lossy().into_owned(),
        data_dir: data_dir.to_string_lossy().into_owned(),
        allow_legacy_migration: false,
        ..AppOptions::default()
    };
    let app = SebTypeApp::new(ptr::null_mut(), opts);
    let portal = IbusPortal::new(app.clone(), ptr::null_mut(), ptr::null_mut());

    // Trusted RecentContext scope comes strictly from the authenticated sender PID, never untrusted clientName.
    let wechat = IbusContext::new(
        &portal,
        1,
        "/org/freedesktop/IBus/InputContext_1".to_string(),
        ":1.10".to_string(),
        "wechat".to_string(),
        true,
        ibus::scope_from_authenticated_pid(1001),
    );
    let spoofed_wechat = IbusContext::new(
        &portal,
        2,
        "/org/freedesktop/IBus/InputContext_2".to_string(),
        ":1.11".to_string(),
        "wechat".to_string(),
        true,
        ibus::scope_from_authenticated_pid(2002),
    );
    let unauthenticated_ctx = IbusContext::new(
        &portal,
        3,
        "/org/freedesktop/IBus/InputContext_3".to_string(),
        ":1.12".to_string(),
        "wechat".to_string(),
        true,
        String::new(),
    );

    // Surrounding text must NOT cold-start a stopped engine.
    portal.focus_context(&wechat);
    app.select_language(Lang::Chinese);
    app.with_core_mut(|c| c.stop(Lang::Chinese));
    assert!(app.with_core_mut(|c| c.running(Lang::Chinese).is_none()));
    assert_eq!(
        app.with_core(|c| c.active_scope().to_string()),
        "ibus-pid:1001"
    );
    wechat.on_surrounding_text("未启动时的上下文".to_string(), 8, 8);
    assert!(app.with_core_mut(|c| c.running(Lang::Chinese).is_none()));
    assert_eq!(wechat.context_push_count(), 0);

    // Once the engine is running, cached surrounding text is forwarded when FocusIn runs.
    assert!(app.with_core_mut(|c| c.engine(Lang::Chinese).is_some()));
    portal.unfocus_context(&wechat);
    wechat.on_surrounding_text("你好世界".to_string(), 2, 2);
    assert_eq!(wechat.context_push_count(), 0); // not focused yet
    portal.focus_context(&wechat);
    assert_eq!(
        app.with_core(|c| c.active_scope().to_string()),
        "ibus-pid:1001"
    );
    assert_eq!(wechat.context_push_count(), 1);

    // Duplicate surrounding text while idle is deduplicated.
    wechat.on_surrounding_text("你好世界".to_string(), 2, 2);
    assert_eq!(wechat.context_push_count(), 1);

    // Changed surrounding text forwards once.
    wechat.on_surrounding_text("你好世界！".to_string(), 5, 5);
    assert_eq!(wechat.context_push_count(), 2);

    // Password content type blocks surrounding text forwarding and clears scope.
    wechat.on_content_type(ibus::PURPOSE_PASSWORD, 0);
    assert_eq!(app.with_core(|c| c.field()), Field::Password);
    assert!(app.with_core(|c| c.active_scope().is_empty()));
    wechat.on_surrounding_text("my-password".to_string(), 11, 11);
    assert_eq!(wechat.context_push_count(), 2);

    // Focus out clears scope and stale surrounding text snapshot.
    portal.unfocus_context(&wechat);
    assert!(app.with_core(|c| c.active_scope().is_empty()));

    // Refocusing without a new surrounding_text event must NOT forward stale pre-blur text.
    wechat.on_content_type(0, 0);
    portal.focus_context(&wechat);
    wechat.on_surrounding_text("聚焦前文本".to_string(), 5, 5);
    let pushes_before_blur = wechat.context_push_count();
    assert_eq!(pushes_before_blur, 3);
    portal.unfocus_context(&wechat);
    portal.focus_context(&wechat);
    assert_eq!(wechat.context_push_count(), pushes_before_blur);
    portal.unfocus_context(&wechat);

    // Another process claiming clientName="wechat" gets its own PID scope, never PID 1001's.
    portal.focus_context(&spoofed_wechat);
    assert_eq!(
        app.with_core(|c| c.active_scope().to_string()),
        "ibus-pid:2002"
    );

    // Unauthenticated client (PID lookup failed) receives no scope even with a valid clientName.
    portal.focus_context(&unauthenticated_ctx);
    assert!(app.with_core(|c| c.active_scope().is_empty()));
    portal.unfocus_context(&unauthenticated_ctx);
}
