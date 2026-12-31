//! Tests for Windows protocol `has_before` round-trip, trusted PID scoping, hybrid TSF
//! surrounding-text forwarding into `sebtype_core::Core`, expanded candidate box, tray/menu/state
//! language handling, and Windows 11 24H2 shell chrome classification.

use std::sync::{Arc, Mutex};

use sebtype_core::{
    Candidate, Core, Edit, Engine, Field, Key, Lang, MenuItemKind, Page, Preedit, RecentContext,
    Segment, Settings,
};
use sebtype_win_server::protocol::{
    decode_reply, decode_request, encode_reply, encode_request, Composer, Op, Reply, Request,
};
use sebtype_win_server::server_context::{
    apply_client_scope, apply_request_context, apply_request_field,
    clear_client_scope_on_focus_out, clear_stale_context_on_switch, consume_suppressed_notice,
    follow_language, handle_focus_in_request, handle_language_request, handle_latin_request,
    handle_menu_request, handle_reset_request, handle_state_request, is_shell_host_exe,
    is_taskbar_window_class, resolve_legacy_wubi_lang, resolve_other_composer,
    should_clear_on_take_over, state_reply,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct ContextCall {
    before: String,
    after: String,
    selection: bool,
}

#[derive(Default)]
struct MockState {
    context_calls: Vec<ContextCall>,
    recent_scope: String,
    live_context: String,
    retain_context_on_clear: bool,
    pending_delete_before: i32,
    field: Option<Field>,
    learning: Option<bool>,
    clear_count: i32,
    commit: String,
    preedit_text: String,
    composing: bool,
    latin: bool,
    alternate: bool,
}

struct MockEngine {
    st: Arc<Mutex<MockState>>,
}

impl MockEngine {
    fn new() -> (Self, Arc<Mutex<MockState>>) {
        let st = Arc::new(Mutex::new(MockState::default()));
        (
            Self {
                st: Arc::clone(&st),
            },
            st,
        )
    }
}

impl Engine for MockEngine {
    fn key(&mut self, k: &Key) -> bool {
        let mut st = self.st.lock().unwrap();
        if !k.release && k.sym == b'a' as u32 {
            st.commit = "你".to_owned();
            st.composing = false;
            return true;
        }
        if !k.release && k.sym == b'n' as u32 {
            st.composing = true;
            st.preedit_text = "n".to_owned();
            return true;
        }
        false
    }

    fn take_commit(&mut self) -> String {
        std::mem::take(&mut self.st.lock().unwrap().commit)
    }

    fn preedit(&mut self) -> Preedit {
        let st = self.st.lock().unwrap();
        let mut p = Preedit::default();
        if !st.preedit_text.is_empty() {
            p.segments
                .push(Segment::new(st.preedit_text.clone(), true, false));
        }
        p
    }

    fn page(&mut self) -> Page {
        Page::default()
    }

    fn select(&mut self, _: i32) {}
    fn change_page(&mut self, _: bool) {}

    fn clear(&mut self) {
        let mut st = self.st.lock().unwrap();
        st.composing = false;
        st.preedit_text.clear();
        if !st.retain_context_on_clear {
            st.live_context.clear();
        }
        st.clear_count += 1;
    }

    fn unfinished(&mut self) -> String {
        self.st.lock().unwrap().preedit_text.clone()
    }

    fn take_edit(&mut self) -> Edit {
        let del = std::mem::replace(&mut self.st.lock().unwrap().pending_delete_before, 0);
        Edit {
            delete_before: del,
            ..Edit::default()
        }
    }

    fn flush(&mut self) {
        let mut st = self.st.lock().unwrap();
        if st.composing {
            st.commit = std::mem::take(&mut st.preedit_text);
            st.composing = false;
        }
    }

    fn composing(&mut self) -> bool {
        self.st.lock().unwrap().composing
    }

    fn latin(&mut self) -> bool {
        self.st.lock().unwrap().latin
    }

    fn set_latin(&mut self, on: bool) {
        let mut st = self.st.lock().unwrap();
        if on && st.composing {
            st.commit = std::mem::take(&mut st.preedit_text);
            st.composing = false;
        }
        st.latin = on;
    }

    fn alternate(&mut self) -> bool {
        self.st.lock().unwrap().alternate
    }

    fn set_alternate(&mut self, on: bool) {
        self.st.lock().unwrap().alternate = on;
    }

    fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        let mut st = self.st.lock().unwrap();
        st.live_context = before.to_owned();
        st.context_calls.push(ContextCall {
            before: before.to_owned(),
            after: after.to_owned(),
            selection,
        });
    }

    fn set_recent_context(&mut self, _recent: Option<Arc<RecentContext>>, scope: &str) {
        self.st.lock().unwrap().recent_scope = scope.to_owned();
    }

    fn set_field(&mut self, field: Field) {
        self.st.lock().unwrap().field = Some(field);
    }

    fn apply_settings(&mut self, _settings: &Settings, learning: bool) {
        self.st.lock().unwrap().learning = Some(learning);
    }
}

#[test]
fn protocol_has_before_round_trip() {
    let mut q = Request::new(Op::FocusIn);
    q.lang = Lang::Chinese;
    q.learning = true;
    q.client = 4242;
    q.thread = 77;
    q.before = "今天天气".to_owned();
    q.has_before = true;

    let wire = encode_request(&q);
    let out = decode_request(&wire).expect("decodes");
    assert_eq!(out.op, Op::FocusIn);
    assert_eq!(out.lang, Lang::Chinese);
    assert!(out.learning);
    assert_eq!(out.client, 4242);
    assert_eq!(out.thread, 77);
    assert_eq!(out.before, "今天天气");
    assert!(out.has_before);

    // Empty field with has_before=true round-trips distinctly.
    let mut empty_q = Request::new(Op::FocusIn);
    empty_q.has_before = true;
    let empty_out = decode_request(&encode_request(&empty_q)).expect("decodes");
    assert!(empty_out.before.is_empty() && empty_out.has_before);

    // Older TIP wire format (missing trailing has_before byte) decodes with has_before=false.
    let pre815 = &wire[..wire.len() - 1];
    let legacy = decode_request(pre815).expect("legacy decodes");
    assert_eq!(legacy.before, "今天天气");
    assert_eq!(legacy.thread, 77);
    assert!(!legacy.has_before);
}

#[test]
fn trusted_pid_scope_and_focus_out() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_slot_cb = Arc::clone(&zh_slot);
    let s = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| {
            if l == Lang::Chinese {
                let (e, st) = MockEngine::new();
                *zh_slot_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            } else {
                None
            }
        }),
        s,
    );
    let _ = core.engine(Lang::Chinese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();

    // Valid PID establishes a RAM-only scope.
    apply_client_scope(&mut core, 1234);
    assert_eq!(core.active_scope(), "win-pid:1234");
    assert_eq!(zh.lock().unwrap().recent_scope, "win-pid:1234");

    // Stale FocusOut from another app (PID 9999) must NOT clear PID 1234's scope.
    clear_client_scope_on_focus_out(&mut core, 9999, 1234, false);
    assert_eq!(core.active_scope(), "win-pid:1234");

    // Unknown PID non-composer FocusOut must NOT clear PID 1234's scope.
    clear_client_scope_on_focus_out(&mut core, 0, 1234, false);
    assert_eq!(core.active_scope(), "win-pid:1234");

    // Focused client FocusOut / disconnect clears scope.
    clear_client_scope_on_focus_out(&mut core, 1234, 1234, false);
    assert!(core.active_scope().is_empty());
    assert!(zh.lock().unwrap().recent_scope.is_empty());

    // PID 0 never receives a named scope.
    apply_client_scope(&mut core, 0);
    assert!(core.active_scope().is_empty());
}

#[test]
fn hybrid_set_context_and_password_gating() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_slot_cb = Arc::clone(&zh_slot);
    let s = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| {
            if l == Lang::Chinese {
                let (e, st) = MockEngine::new();
                *zh_slot_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            } else {
                None
            }
        }),
        s,
    );
    let _ = core.engine(Lang::Chinese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();
    apply_client_scope(&mut core, 5678);

    // FocusIn with has_before=false leaves own-commit tracking untouched.
    let mut locked_focus = Request::new(Op::FocusIn);
    locked_focus.has_before = false;
    apply_request_context(&mut core, &locked_focus);
    assert!(zh.lock().unwrap().context_calls.is_empty());

    // FocusIn with has_before=true and non-empty before forwards surrounding text.
    let mut focus_text = Request::new(Op::FocusIn);
    focus_text.before = "我在写代码".to_owned();
    focus_text.has_before = true;
    apply_request_context(&mut core, &focus_text);
    {
        let st = zh.lock().unwrap();
        assert_eq!(st.context_calls.len(), 1);
        assert_eq!(st.context_calls.last().unwrap().before, "我在写代码");
        assert!(st.context_calls.last().unwrap().after.is_empty());
        assert!(!st.context_calls.last().unwrap().selection);
    }

    // Commit a turn, then FocusIn with has_before=true and empty before flushes pending turn.
    assert!(core.key(&Key::new(b'a' as u32, 0, false)));
    assert_eq!(core.take_commit(), "你");
    let mut empty_focus = Request::new(Op::FocusIn);
    empty_focus.has_before = true;
    apply_request_context(&mut core, &empty_focus);
    {
        let st = zh.lock().unwrap();
        assert_eq!(st.context_calls.len(), 2);
        assert!(st.context_calls.last().unwrap().before.is_empty());
    }
    assert_eq!(core.recent_context().recent_text("win-pid:5678", 512), "你");

    // Op::Key with has_before=true forwards fresh context.
    let mut first_key = Request::new(Op::Key);
    first_key.before = "移动到这里".to_owned();
    first_key.has_before = true;
    apply_request_context(&mut core, &first_key);
    assert_eq!(zh.lock().unwrap().context_calls.len(), 3);
    assert_eq!(
        zh.lock().unwrap().context_calls.last().unwrap().before,
        "移动到这里"
    );

    // Op::Key with has_before=false and empty before does NOT call set_context.
    let mid_comp_key = Request::new(Op::Key);
    apply_request_context(&mut core, &mid_comp_key);
    assert_eq!(zh.lock().unwrap().context_calls.len(), 3);

    // Backward compat: older TIP sending non-empty before with has_before=false still forwards.
    let mut legacy_undo = Request::new(Op::Key);
    legacy_undo.before = "今日".to_owned();
    apply_request_context(&mut core, &legacy_undo);
    assert_eq!(zh.lock().unwrap().context_calls.len(), 4);
    assert_eq!(
        zh.lock().unwrap().context_calls.last().unwrap().before,
        "今日"
    );

    // Password field NEVER forwards surrounding text even if has_before=true.
    core.set_field(Field::Password, false);
    let mut pwd_focus = Request::new(Op::FocusIn);
    pwd_focus.before = "secret123".to_owned();
    pwd_focus.has_before = true;
    apply_request_context(&mut core, &pwd_focus);
    let mut pwd_key = Request::new(Op::Key);
    pwd_key.before = "secret123".to_owned();
    pwd_key.has_before = true;
    apply_request_context(&mut core, &pwd_key);
    assert_eq!(zh.lock().unwrap().context_calls.len(), 4);
}

#[test]
fn focus_in_does_not_cold_start_stopped_engine() {
    for target_lang in [Lang::Chinese, Lang::Wubi, Lang::Japanese] {
        let factory_calls = Arc::new(Mutex::new(0usize));
        let fc_cb = Arc::clone(&factory_calls);
        let s = Settings {
            languages: vec![Lang::Chinese, Lang::Wubi, Lang::Japanese, Lang::English],
            ..Settings::default()
        };
        let mut core = Core::with_default_clock(
            Box::new(move |l| {
                if l == target_lang {
                    *fc_cb.lock().unwrap() += 1;
                    Some(Box::new(MockEngine::new().0))
                } else {
                    None
                }
            }),
            s,
        );
        core.select_language(target_lang);
        apply_client_scope(&mut core, 7001);
        assert!(core.running(target_lang).is_none());

        let mut focus_in = Request::new(Op::FocusIn);
        focus_in.lang = target_lang;
        focus_in.before = "冷启动不应发生".to_owned();
        focus_in.has_before = true;
        assert!(!apply_request_context(&mut core, &focus_in));
        assert_eq!(*factory_calls.lock().unwrap(), 0);
        assert!(core.running(target_lang).is_none());

        let mut lang_req = Request::new(Op::Language);
        lang_req.lang = target_lang;
        lang_req.before = "切换语言也不应冷启动".to_owned();
        lang_req.has_before = true;
        assert!(!apply_request_context(&mut core, &lang_req));
        assert_eq!(*factory_calls.lock().unwrap(), 0);
        assert!(core.running(target_lang).is_none());

        let mut key_req = Request::new(Op::Key);
        key_req.lang = target_lang;
        key_req.before = "首次按键上下文".to_owned();
        key_req.has_before = true;
        assert!(apply_request_context(&mut core, &key_req));
        assert_eq!(*factory_calls.lock().unwrap(), 1);
        assert!(core.running(target_lang).is_some());
    }
}

#[test]
fn interleaved_focus_in_delayed_focus_out_and_first_key_takeover() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_slot_cb = Arc::clone(&zh_slot);
    let s = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| {
            if l == Lang::Chinese {
                let (e, st) = MockEngine::new();
                *zh_slot_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            } else {
                None
            }
        }),
        s,
    );
    let _ = core.engine(Lang::Chinese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();

    let mut composer = Composer::default();

    // 1. App A commits "你" and starts composing "n".
    apply_client_scope(&mut core, 100);
    let mut a_commit = Request::new(Op::Key);
    a_commit.client = 100;
    a_commit.thread = 10;
    a_commit.lang = Lang::Chinese;
    a_commit.key = Key::new(b'a' as u32, 0, false);
    composer.resets(&a_commit);
    assert!(core.key(&a_commit.key) && core.take_commit() == "你");

    let mut a_comp = Request::new(Op::Key);
    a_comp.client = 100;
    a_comp.thread = 10;
    a_comp.lang = Lang::Chinese;
    a_comp.key = Key::new(b'n' as u32, 0, false);
    composer.resets(&a_comp);
    assert!(core.key(&a_comp.key) && zh.lock().unwrap().composing);

    // 2. App B sends FocusIn with has_before="今天".
    let mut b_focus_in = Request::new(Op::FocusIn);
    b_focus_in.client = 200;
    b_focus_in.thread = 20;
    b_focus_in.lang = Lang::Chinese;
    b_focus_in.before = "今天".to_owned();
    b_focus_in.has_before = true;
    assert!(resolve_other_composer(
        &mut core,
        &mut composer,
        &b_focus_in
    ));
    assert!(!zh.lock().unwrap().composing);
    assert_eq!(core.recent_context().recent_text("win-pid:100", 512), "你");
    assert!(core
        .recent_context()
        .recent_text("win-pid:200", 512)
        .is_empty());

    apply_client_scope(&mut core, 200);
    let focused_scope_pid = 200u32;
    apply_request_context(&mut core, &b_focus_in);
    assert_eq!(core.active_scope(), "win-pid:200");
    assert_eq!(zh.lock().unwrap().live_context, "今天");

    // 3. Delayed FocusOut from App A does not disturb App B.
    let mut a_focus_out = Request::new(Op::FocusOut);
    a_focus_out.client = 100;
    a_focus_out.thread = 10;
    a_focus_out.lang = Lang::Chinese;
    assert!(!composer.resets(&a_focus_out));
    assert!(!clear_client_scope_on_focus_out(
        &mut core,
        100,
        focused_scope_pid,
        false
    ));
    assert_eq!(core.active_scope(), "win-pid:200");
    assert!(core
        .recent_context()
        .recent_text("win-pid:200", 512)
        .is_empty());

    // 4. First key from App B preserves FocusIn's context ("今天").
    let mut b_first_key = Request::new(Op::Key);
    b_first_key.client = 200;
    b_first_key.thread = 20;
    b_first_key.lang = Lang::Chinese;
    b_first_key.key = Key::new(b'n' as u32, 0, false);
    b_first_key.has_before = false;
    let clears_before = zh.lock().unwrap().clear_count;
    assert!(!should_clear_on_take_over(
        &mut core,
        &composer,
        &b_first_key
    ));
    composer.resets(&b_first_key);
    assert_eq!(zh.lock().unwrap().clear_count, clears_before);
    assert_eq!(zh.lock().unwrap().live_context, "今天");
    assert!(core.key(&b_first_key.key) && zh.lock().unwrap().composing);

    // 5. Direct key from App C without FocusIn triggers takeover clear.
    let mut c_direct_key = Request::new(Op::Key);
    c_direct_key.client = 300;
    c_direct_key.thread = 30;
    c_direct_key.lang = Lang::Chinese;
    c_direct_key.key = Key::new(b'n' as u32, 0, false);
    assert!(should_clear_on_take_over(
        &mut core,
        &composer,
        &c_direct_key
    ));
}

#[test]
fn clear_live_context_on_idle_app_switch_and_composing_key_skip() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_slot_cb = Arc::clone(&zh_slot);
    let s = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| {
            if l == Lang::Chinese {
                let (e, st) = MockEngine::new();
                *zh_slot_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            } else {
                None
            }
        }),
        s,
    );
    let _ = core.engine(Lang::Chinese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();

    let mut context_owner_pid = 0u32;

    // App A focuses in with has_before=true and types nothing.
    apply_client_scope(&mut core, 100);
    let mut a_focus = Request::new(Op::FocusIn);
    a_focus.lang = Lang::Chinese;
    a_focus.before = "App A private draft".to_owned();
    a_focus.has_before = true;
    clear_stale_context_on_switch(&mut core, 100, &mut context_owner_pid, true);
    assert!(apply_request_context(&mut core, &a_focus));
    assert_eq!(zh.lock().unwrap().live_context, "App A private draft");
    assert_eq!(context_owner_pid, 100);

    // App B focuses in with has_before=false -> App A's live context MUST be cleared.
    apply_client_scope(&mut core, 200);
    let mut b_focus = Request::new(Op::FocusIn);
    b_focus.lang = Lang::Chinese;
    b_focus.has_before = false;
    clear_stale_context_on_switch(&mut core, 200, &mut context_owner_pid, false);
    assert!(!apply_request_context(&mut core, &b_focus));
    assert!(zh.lock().unwrap().live_context.is_empty());
    assert_eq!(context_owner_pid, 200);

    // While App B is composing, Op::Key with has_before=true must NOT overwrite live context.
    let mut b_start = Request::new(Op::Key);
    b_start.lang = Lang::Chinese;
    b_start.before = "App B live".to_owned();
    b_start.has_before = true;
    b_start.key = Key::new(b'n' as u32, 0, false);
    assert!(apply_request_context(&mut core, &b_start));
    assert!(core.key(&b_start.key) && zh.lock().unwrap().composing);
    assert_eq!(zh.lock().unwrap().live_context, "App B live");

    let mut b_mid_comp = Request::new(Op::Key);
    b_mid_comp.lang = Lang::Chinese;
    b_mid_comp.before = "stale mid-comp".to_owned();
    b_mid_comp.has_before = true;
    b_mid_comp.key = Key::new(b'n' as u32, 0, false);
    assert!(!apply_request_context(&mut core, &b_mid_comp));
    assert_eq!(zh.lock().unwrap().live_context, "App B live");
}

#[test]
fn expanded_protocol_and_composer() {
    let mut q = Request::new(Op::Candidates);
    q.lang = Lang::Chinese;
    q.index = 24;
    q.count = 80;
    q.client = 42;
    q.thread = 7;
    let q_dec = decode_request(&encode_request(&q)).expect("decodes");
    assert_eq!(q_dec.op, Op::Candidates);
    assert_eq!(q_dec.index, 24);
    assert_eq!(q_dec.count, 80);
    assert_eq!(q_dec.client, 42);
    assert_eq!(q_dec.thread, 7);

    let r = Reply {
        refreshed: true,
        has_more: true,
        highlighted: 14,
        page_size: 6,
        page: Page {
            items: vec![Candidate::new("是"), Candidate::new("时")],
            ..Page::default()
        },
        ..Reply::default()
    };
    let r_dec = decode_reply(&encode_reply(&r)).expect("decodes");
    assert!(r_dec.refreshed && r_dec.has_more);
    assert_eq!(r_dec.highlighted, 14);
    assert_eq!(r_dec.page_size, 6);
    assert_eq!(r_dec.page.items.len(), 2);

    let mut c = Composer::default();
    let mut k = Request::new(Op::Key);
    k.client = 100;
    k.thread = 10;
    c.resets(&k);

    let mut same_cand = Request::new(Op::Candidates);
    same_cand.client = 100;
    same_cand.thread = 10;
    let mut other_cand = Request::new(Op::Candidates);
    other_cand.client = 200;
    other_cand.thread = 20;
    assert!(c.resets(&same_cand));
    assert!(!c.resets(&other_cand));

    let mut other_select = Request::new(Op::SelectAt);
    other_select.client = 200;
    other_select.thread = 20;
    assert!(c.takes_over(&other_select));

    let mut other_menu = Request::new(Op::Menu);
    other_menu.client = 200;
    other_menu.thread = 20;
    assert!(c.takes_over(&other_menu));
}

#[test]
fn tray_latin_menu_and_state_language_handling() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let ja_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_cb = Arc::clone(&zh_slot);
    let ja_cb = Arc::clone(&ja_slot);

    let s = Settings {
        languages: vec![Lang::English, Lang::Chinese, Lang::Japanese],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| match l {
            Lang::Chinese => {
                let (e, st) = MockEngine::new();
                *zh_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            }
            Lang::Japanese => {
                let (e, st) = MockEngine::new();
                *ja_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            }
            Lang::English | Lang::Wubi => None,
        }),
        s,
    );
    let mut composer = Composer::default();
    let mut suppress_notice = false;

    assert_eq!(core.language(), Lang::English);

    // Op::State liveness probe (lang == English) does not change core.language().
    let probe = Request::new(Op::State);
    handle_state_request(&mut core, &mut composer, &probe, &mut suppress_notice);
    assert_eq!(core.language(), Lang::English);

    // Op::Latin with Chinese switches core to Chinese and toggles Latin without FocusIn.
    let mut zh_latin = Request::new(Op::Latin);
    zh_latin.lang = Lang::Chinese;
    zh_latin.client = 100;
    zh_latin.thread = 10;
    assert!(
        handle_latin_request(&mut core, &mut composer, &zh_latin, &mut suppress_notice).is_empty()
    );
    assert_eq!(core.language(), Lang::Chinese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();
    assert!(zh.lock().unwrap().latin);
    assert_eq!(core.icon(), "zh-a");

    // Second Op::Latin toggles Chinese back to 中.
    assert!(
        handle_latin_request(&mut core, &mut composer, &zh_latin, &mut suppress_notice).is_empty()
    );
    assert!(!zh.lock().unwrap().latin);
    assert_eq!(core.icon(), "zh");

    // Op::Latin while composing commits unfinished preedit.
    let mut key_n = Request::new(Op::Key);
    key_n.lang = Lang::Chinese;
    key_n.client = 100;
    key_n.thread = 10;
    key_n.key = Key::new(b'n' as u32, 0, false);
    composer.resets(&key_n);
    assert!(core.key(&key_n.key) && zh.lock().unwrap().composing);
    let committed = handle_latin_request(&mut core, &mut composer, &zh_latin, &mut suppress_notice);
    assert_eq!(committed, "n");
    assert!(!zh.lock().unwrap().composing);
    assert!(zh.lock().unwrap().latin);
    assert_eq!(core.icon(), "zh-a");

    // Op::State with Japanese populates Japanese menu & icon before any keystroke.
    let mut ja_state = Request::new(Op::State);
    ja_state.lang = Lang::Japanese;
    handle_state_request(&mut core, &mut composer, &ja_state, &mut suppress_notice);
    assert_eq!(core.language(), Lang::Japanese);
    assert_eq!(core.icon(), "hira");
    let ja_menu = core.menu();
    let ja_switch_idx = ja_menu
        .iter()
        .position(|m| m.kind == MenuItemKind::Switch)
        .expect("Japanese menu has Switch item");

    // Even if core moved back to Chinese, Op::Menu with Japanese acts on Japanese's menu!
    follow_language(&mut core, Lang::Chinese);
    assert_eq!(core.language(), Lang::Chinese);
    let mut ja_menu_pick = Request::new(Op::Menu);
    ja_menu_pick.lang = Lang::Japanese;
    ja_menu_pick.index = ja_switch_idx as i32;
    assert!(handle_menu_request(
        &mut core,
        &mut composer,
        &ja_menu_pick,
        &mut suppress_notice
    ));
    assert_eq!(core.language(), Lang::Japanese);
    let ja = ja_slot.lock().unwrap().clone().unwrap();
    assert!(ja.lock().unwrap().alternate);
    assert_eq!(core.icon(), "kata");

    // Op::Latin with Japanese toggles Direct (ja-a) and back to Katakana (kata).
    let mut ja_latin = Request::new(Op::Latin);
    ja_latin.lang = Lang::Japanese;
    assert!(
        handle_latin_request(&mut core, &mut composer, &ja_latin, &mut suppress_notice).is_empty()
    );
    assert!(ja.lock().unwrap().latin && core.icon() == "ja-a");
    assert!(
        handle_latin_request(&mut core, &mut composer, &ja_latin, &mut suppress_notice).is_empty()
    );
    assert!(!ja.lock().unwrap().latin && core.icon() == "kata");

    // Legacy TIP (q.lang == English) preserves current core.language().
    let legacy_latin = Request::new(Op::Latin);
    assert_eq!(legacy_latin.lang, Lang::English);
    assert!(handle_latin_request(
        &mut core,
        &mut composer,
        &legacy_latin,
        &mut suppress_notice
    )
    .is_empty());
    assert_eq!(core.language(), Lang::Japanese);
    assert!(ja.lock().unwrap().latin);
}

#[test]
fn taskbar_and_shell_host_classification() {
    for cls in [
        "Shell_TrayWnd",
        "shell_secondarytraywnd",
        "NotifyIconOverflowWindow",
        "TopLevelWindowForOverflowXamlIsland",
        "Shell_InputSwitchTopLevelWindow",
        "Shell_InputSwitchDismissOverlayWindow",
        "Xaml_WindowedPopupClass",
    ] {
        assert!(is_taskbar_window_class(cls), "expected shell class: {cls}");
    }
    assert!(!is_taskbar_window_class("Notepad"));
    assert!(!is_taskbar_window_class("Chrome_WidgetWin_1"));

    assert!(is_shell_host_exe("TextInputHost.exe"));
    assert!(is_shell_host_exe("TEXTINPUTHOST.EXE"));
    assert!(is_shell_host_exe("ctfmon.exe"));
    assert!(is_shell_host_exe("CTFMON.EXE"));
    assert!(!is_shell_host_exe("notepad.exe"));
    assert!(!is_shell_host_exe("explorer.exe"));
}

#[test]
fn resolve_legacy_wubi_lang_remaps_only_wubi_only_configs() {
    let resolve = resolve_legacy_wubi_lang;
    let migrated = Settings::parse("[Chinese]\nScheme=wubi86\n");
    let expected = vec![Lang::English, Lang::Wubi, Lang::Japanese];
    assert_eq!(migrated.languages, expected);
    assert_eq!(resolve(&migrated, Lang::Chinese), Lang::Wubi);
    assert_eq!(resolve(&migrated, Lang::Wubi), Lang::Wubi);
    assert_eq!(resolve(&migrated, Lang::Japanese), Lang::Japanese);
    assert_eq!(resolve(&migrated, Lang::English), Lang::English);

    let both = Settings::parse("[Languages]\nOrder=en,zh,wb,ja\n");
    assert_eq!(resolve(&both, Lang::Chinese), Lang::Chinese);
    assert_eq!(resolve(&both, Lang::Wubi), Lang::Wubi);

    let defaults = Settings::default();
    assert_eq!(resolve(&defaults, Lang::Chinese), Lang::Chinese);
}

#[test]
fn clear_stale_context_handles_auth_pid_zero_and_multilang_switches() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let wb_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let ja_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_cb = Arc::clone(&zh_slot);
    let wb_cb = Arc::clone(&wb_slot);
    let ja_cb = Arc::clone(&ja_slot);

    let s = Settings {
        languages: vec![Lang::Chinese, Lang::Wubi, Lang::Japanese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| match l {
            Lang::Chinese => {
                let (e, st) = MockEngine::new();
                *zh_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            }
            Lang::Wubi => {
                let (e, st) = MockEngine::new();
                *wb_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            }
            Lang::Japanese => {
                let (e, st) = MockEngine::new();
                *ja_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            }
            Lang::English => None,
        }),
        s,
    );
    let _ = core.engine(Lang::Chinese);
    let _ = core.engine(Lang::Wubi);
    let _ = core.engine(Lang::Japanese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();
    let wb = wb_slot.lock().unwrap().clone().unwrap();
    let ja = ja_slot.lock().unwrap().clone().unwrap();

    let mut owner = 0u32;

    // 1. Sequence A (100) -> unknown (0, sets context) -> B (200, no surrounding text):
    //    `auth_pid == 0` must NEVER zero out `owner` and disable switch-clearing for B.
    let mut a_focus = Request::new(Op::FocusIn);
    a_focus.lang = Lang::Chinese;
    a_focus.before = "App A secret".to_owned();
    a_focus.has_before = true;
    clear_stale_context_on_switch(&mut core, 100, &mut owner, true);
    assert!(apply_request_context(&mut core, &a_focus));
    assert_eq!(zh.lock().unwrap().live_context, "App A secret");
    assert_eq!(owner, 100);

    let mut unknown_focus = Request::new(Op::FocusIn);
    unknown_focus.lang = Lang::Chinese;
    unknown_focus.before = "Unknown client draft".to_owned();
    unknown_focus.has_before = true;
    clear_stale_context_on_switch(&mut core, 0, &mut owner, true);
    assert_ne!(owner, 0, "auth_pid == 0 must not reset owner to 0");
    assert!(apply_request_context(&mut core, &unknown_focus));
    assert_eq!(zh.lock().unwrap().live_context, "Unknown client draft");

    clear_stale_context_on_switch(&mut core, 200, &mut owner, false);
    assert!(zh.lock().unwrap().live_context.is_empty());
    assert_eq!(owner, 200);

    // 2. Sequence A (100) -> unknown (0, will_set=false then sets context) -> A (100, will_set=false):
    //    Switching away to `0` clears A's context immediately, and returning to A clears anything `0`
    //    left behind so `0`'s context never leaks back into A.
    clear_stale_context_on_switch(&mut core, 100, &mut owner, true);
    assert!(apply_request_context(&mut core, &a_focus));
    assert_eq!(zh.lock().unwrap().live_context, "App A secret");

    clear_stale_context_on_switch(&mut core, 0, &mut owner, false);
    assert!(zh.lock().unwrap().live_context.is_empty());
    assert_ne!(owner, 0);

    // Simulate client 0 acquiring live context (e.g. from its own commit/key).
    zh.lock().unwrap().live_context = "Client 0 commit".to_owned();
    clear_stale_context_on_switch(&mut core, 100, &mut owner, false);
    assert!(zh.lock().unwrap().live_context.is_empty());
    assert_eq!(owner, 100);

    // 3. Multi-language switch clearing: A populates zh, wb, and ja; B arrives with zh surrounding
    //    text -> wb and ja must ALSO be cleared so switching B to wb/ja never sees A's context.
    zh.lock().unwrap().live_context = "A zh".to_owned();
    wb.lock().unwrap().live_context = "A wb".to_owned();
    ja.lock().unwrap().live_context = "A ja".to_owned();
    clear_stale_context_on_switch(&mut core, 200, &mut owner, true);
    assert_eq!(zh.lock().unwrap().live_context, "A zh"); // overwritten by caller's apply_request_context
    assert!(wb.lock().unwrap().live_context.is_empty());
    assert!(ja.lock().unwrap().live_context.is_empty());
}

#[test]
fn op_reset_cross_thread_isolation() {
    let mut composer = Composer::default();
    let mut key = Request::new(Op::Key);
    key.client = 500;
    key.thread = 42;
    composer.resets(&key);

    // Another thread in the SAME PID must NOT reset the active composition.
    let mut sibling_reset = Request::new(Op::Reset);
    sibling_reset.client = 500;
    sibling_reset.thread = 99;
    assert!(!composer.resets(&sibling_reset));

    // Same PID + same thread resets cleanly.
    let mut own_reset = Request::new(Op::Reset);
    own_reset.client = 500;
    own_reset.thread = 42;
    assert!(composer.resets(&own_reset));

    // Process-level timeout recovery probe (`thread == 0`) for same PID still resets.
    let mut probe_reset = Request::new(Op::Reset);
    probe_reset.client = 500;
    probe_reset.thread = 0;
    assert!(composer.resets(&probe_reset));

    // Different PID never resets, even with `thread == 0`.
    let mut other_pid_reset = Request::new(Op::Reset);
    other_pid_reset.client = 600;
    other_pid_reset.thread = 0;
    assert!(!composer.resets(&other_pid_reset));

    // Legacy composer without thread id (`self.thread == 0`) still accepts same-PID Reset.
    let mut legacy_key = Request::new(Op::Key);
    legacy_key.client = 700;
    legacy_key.thread = 0;
    composer.resets(&legacy_key);
    let mut modern_reset = Request::new(Op::Reset);
    modern_reset.client = 700;
    modern_reset.thread = 88;
    assert!(composer.resets(&modern_reset));
}

#[test]
fn op_language_context_consistency_across_zh_wb_ja() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let wb_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let ja_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_cb = Arc::clone(&zh_slot);
    let wb_cb = Arc::clone(&wb_slot);
    let ja_cb = Arc::clone(&ja_slot);

    let s = Settings {
        languages: vec![Lang::Chinese, Lang::Wubi, Lang::Japanese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| match l {
            Lang::Chinese => {
                let (e, st) = MockEngine::new();
                *zh_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            }
            Lang::Wubi => {
                let (e, st) = MockEngine::new();
                *wb_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            }
            Lang::Japanese => {
                let (e, st) = MockEngine::new();
                *ja_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            }
            Lang::English => None,
        }),
        s,
    );
    let _ = core.engine(Lang::Chinese);
    let _ = core.engine(Lang::Wubi);
    let _ = core.engine(Lang::Japanese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();
    let wb = wb_slot.lock().unwrap().clone().unwrap();
    let ja = ja_slot.lock().unwrap().clone().unwrap();

    let mut owner = 0u32;

    // App A populates Chinese and Japanese context.
    apply_client_scope(&mut core, 100);
    core.select_language(Lang::Japanese);
    let mut a_ja = Request::new(Op::Language);
    a_ja.lang = Lang::Japanese;
    a_ja.before = "東京".to_owned();
    a_ja.has_before = true;
    clear_stale_context_on_switch(&mut core, 100, &mut owner, true);
    assert!(apply_request_context(&mut core, &a_ja));
    assert_eq!(ja.lock().unwrap().live_context, "東京");

    // App B switches to Wubi via Op::Language with no surrounding text -> App A's ja context is
    // cleared and owner updates to 200.
    apply_client_scope(&mut core, 200);
    core.select_language(Lang::Wubi);
    let mut b_wb = Request::new(Op::Language);
    b_wb.lang = Lang::Wubi;
    clear_stale_context_on_switch(&mut core, 200, &mut owner, false);
    assert!(!apply_request_context(&mut core, &b_wb));
    assert!(ja.lock().unwrap().live_context.is_empty());
    assert!(wb.lock().unwrap().live_context.is_empty());
    assert_eq!(owner, 200);

    // App B switches to Chinese via Op::Language with fresh surrounding text.
    core.select_language(Lang::Chinese);
    let mut b_zh = Request::new(Op::Language);
    b_zh.lang = Lang::Chinese;
    b_zh.before = "五笔切拼音".to_owned();
    b_zh.has_before = true;
    clear_stale_context_on_switch(&mut core, 200, &mut owner, true);
    assert!(apply_request_context(&mut core, &b_zh));
    assert_eq!(zh.lock().unwrap().live_context, "五笔切拼音");
}

#[test]
fn password_field_gating_and_protocol_defense_in_depth() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_cb = Arc::clone(&zh_slot);
    let s = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| {
            if l == Lang::Chinese {
                let (e, st) = MockEngine::new();
                *zh_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            } else {
                None
            }
        }),
        s,
    );
    let _ = core.engine(Lang::Chinese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();
    apply_client_scope(&mut core, 4321);

    // Commit a normal turn so `pending_turn` is populated.
    assert!(core.key(&Key::new(b'a' as u32, 0, false)));
    assert_eq!(core.take_commit(), "你");
    assert_eq!(zh.lock().unwrap().recent_scope, "win-pid:4321");

    // Wire round-trip a password FocusIn request and feed it into `apply_request_field`.
    let mut pwd_req = Request::new(Op::FocusIn);
    pwd_req.lang = Lang::Chinese;
    pwd_req.learning = true; // Even if a buggy client leaves learning=true, password forces false!
    pwd_req.password = true;
    pwd_req.before = "hunter2".to_owned();
    pwd_req.has_before = true;
    let decoded = decode_request(&encode_request(&pwd_req)).expect("password FocusIn decodes");
    assert!(decoded.password);

    assert!(apply_request_field(
        &mut core,
        decoded.password,
        decoded.learning
    ));
    assert_eq!(core.field(), Field::Password);
    assert!(!core.field_learning());
    assert_eq!(zh.lock().unwrap().field, Some(Field::Password));
    assert_eq!(zh.lock().unwrap().learning, Some(false));
    assert!(zh.lock().unwrap().recent_scope.is_empty());

    // Redundant call with same password state is a no-op.
    assert!(!apply_request_field(&mut core, true, false));

    // Surrounding text on FocusIn, Language, and Key is blocked in Field::Password.
    assert!(!apply_request_context(&mut core, &decoded));
    let mut pwd_key = Request::new(Op::Key);
    pwd_key.before = "hunter2".to_owned();
    pwd_key.has_before = true;
    assert!(!apply_request_context(&mut core, &pwd_key));
    let mut pwd_lang = Request::new(Op::Language);
    pwd_lang.before = "hunter2".to_owned();
    pwd_lang.has_before = true;
    assert!(!apply_request_context(&mut core, &pwd_lang));
    assert!(zh.lock().unwrap().context_calls.is_empty());

    // Returning to a normal text field restores Field::Text, learning, scope, and surrounding text.
    assert!(apply_request_field(&mut core, false, true));
    assert_eq!(core.field(), Field::Text);
    assert!(core.field_learning());
    assert_eq!(zh.lock().unwrap().field, Some(Field::Text));
    assert_eq!(zh.lock().unwrap().learning, Some(true));
    assert_eq!(zh.lock().unwrap().recent_scope, "win-pid:4321");

    let mut text_focus = Request::new(Op::FocusIn);
    text_focus.before = "普通输入框".to_owned();
    text_focus.has_before = true;
    assert!(apply_request_context(&mut core, &text_focus));
    assert_eq!(zh.lock().unwrap().live_context, "普通输入框");
}

#[test]
fn foreground_switch_while_composing_defers_owner_until_focus_in_clears_context() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_cb = Arc::clone(&zh_slot);
    let s = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| {
            if l == Lang::Chinese {
                let (e, st) = MockEngine::new();
                st.lock().unwrap().retain_context_on_clear = true;
                *zh_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            } else {
                None
            }
        }),
        s,
    );
    let _ = core.engine(Lang::Chinese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();

    let mut composer = Composer::default();
    let mut focused_client = 100u32;
    let mut focused_scope_pid = 100u32;
    let mut context_owner_pid = 0u32;
    let mut suppress_notice = false;

    // 1. App A (100) sets live context and starts composing.
    apply_client_scope(&mut core, 100);
    let mut a_key = Request::new(Op::Key);
    a_key.client = 100;
    a_key.thread = 10;
    a_key.lang = Lang::Chinese;
    a_key.before = "App A secret".to_owned();
    a_key.has_before = true;
    a_key.key = Key::new(b'n' as u32, 0, false);
    composer.resets(&a_key);
    clear_stale_context_on_switch(&mut core, 100, &mut context_owner_pid, true);
    assert!(apply_request_context(&mut core, &a_key));
    assert!(core.key(&a_key.key));
    assert!(zh.lock().unwrap().composing);
    assert_eq!(zh.lock().unwrap().live_context, "App A secret");
    assert_eq!(context_owner_pid, 100);

    // 2. Win32 foreground hook fires for App B (200) BEFORE A's FocusOut or B's FocusIn.
    //    Because A is still composing, ownership transfer MUST be deferred (staying 100).
    clear_stale_context_on_switch(&mut core, 200, &mut context_owner_pid, false);
    assert_eq!(
        context_owner_pid, 100,
        "owner must not transfer to B while A is composing"
    );
    assert_eq!(zh.lock().unwrap().live_context, "App A secret");

    // 3. App B (200) sends FocusIn with has_before=false.
    //    `resolve_other_composer` clears A's composition (while MockEngine retains `live_context`
    //    across `clear()`, modeling Chinese `field_text`), and `handle_focus_in_request` then sees
    //    `context_owner_pid == 100 != 200`, wipes `"App A secret"`, and transfers owner to 200.
    let mut b_focus_in = Request::new(Op::FocusIn);
    b_focus_in.client = 200;
    b_focus_in.thread = 20;
    b_focus_in.lang = Lang::Chinese;
    b_focus_in.has_before = false;
    assert!(resolve_other_composer(
        &mut core,
        &mut composer,
        &b_focus_in
    ));
    assert!(!zh.lock().unwrap().composing);
    assert_eq!(zh.lock().unwrap().live_context, "App A secret");

    let _reply = handle_focus_in_request(
        &mut core,
        &mut composer,
        &b_focus_in,
        200,
        200,
        &mut focused_client,
        &mut focused_scope_pid,
        &mut context_owner_pid,
        &mut suppress_notice,
    );
    assert!(
        zh.lock().unwrap().live_context.is_empty(),
        "B FocusIn must clear A's retained live context after deferred foreground switch"
    );
    assert_eq!(context_owner_pid, 200);
}

#[test]
fn complete_focus_in_and_language_handlers_never_cold_start_stopped_engines() {
    for target_lang in [Lang::Chinese, Lang::Wubi, Lang::Japanese] {
        let factory_calls = Arc::new(Mutex::new(0usize));
        let fc_cb = Arc::clone(&factory_calls);
        let s = Settings {
            languages: vec![Lang::English, Lang::Chinese, Lang::Wubi, Lang::Japanese],
            ..Settings::default()
        };
        let mut core = Core::with_default_clock(
            Box::new(move |l| {
                if l == target_lang {
                    *fc_cb.lock().unwrap() += 1;
                    Some(Box::new(MockEngine::new().0))
                } else {
                    None
                }
            }),
            s,
        );
        let mut composer = Composer::default();
        let mut focused_client = 0u32;
        let mut focused_scope_pid = 0u32;
        let mut context_owner_pid = 0u32;
        let mut suppress_notice = false;

        // Complete Op::FocusIn handler + reply path must NOT cold-start `target_lang`.
        let mut focus_in = Request::new(Op::FocusIn);
        focus_in.client = 100;
        focus_in.thread = 10;
        focus_in.lang = target_lang;
        focus_in.before = "冷启动不应发生".to_owned();
        focus_in.has_before = true;
        resolve_other_composer(&mut core, &mut composer, &focus_in);
        apply_request_field(&mut core, focus_in.password, focus_in.learning);
        let focus_reply = handle_focus_in_request(
            &mut core,
            &mut composer,
            &focus_in,
            100,
            100,
            &mut focused_client,
            &mut focused_scope_pid,
            &mut context_owner_pid,
            &mut suppress_notice,
        );
        assert_eq!(*factory_calls.lock().unwrap(), 0);
        assert!(core.running(target_lang).is_none());
        assert_eq!(focus_reply.lang, target_lang);
        assert!(!focus_reply.icon.is_empty());
        assert!(!focus_reply.menu.is_empty());
        assert!(focus_reply.notice.is_empty());
        assert!(suppress_notice);

        // Complete Op::Language handler + reply path must ALSO NOT cold-start `target_lang`.
        let mut lang_req = Request::new(Op::Language);
        lang_req.client = 200;
        lang_req.thread = 20;
        lang_req.lang = target_lang;
        lang_req.before = "切换语言也不应冷启动".to_owned();
        lang_req.has_before = true;
        resolve_other_composer(&mut core, &mut composer, &lang_req);
        let lang_reply = handle_language_request(
            &mut core,
            &mut composer,
            &lang_req,
            200,
            200,
            &mut focused_client,
            &mut focused_scope_pid,
            &mut context_owner_pid,
            &mut suppress_notice,
        );
        assert_eq!(*factory_calls.lock().unwrap(), 0);
        assert!(core.running(target_lang).is_none());
        assert_eq!(lang_reply.lang, target_lang);
        assert!(!lang_reply.icon.is_empty());
        assert!(!lang_reply.menu.is_empty());
        assert!(lang_reply.notice.is_empty());

        // When the user later sends Op::Key, consuming the suppressed notice prevents a stale
        // FocusIn/Language toast from leaking onto the first keystroke.
        consume_suppressed_notice(&mut core, &mut suppress_notice);
        assert!(!suppress_notice);
        assert_eq!(*factory_calls.lock().unwrap(), 1);
        let key_reply = state_reply(&mut core, true, String::new(), true, &mut suppress_notice);
        assert!(key_reply.notice.is_empty());
    }

    // Switching from a running composing engine (with commit_on_switch and pending delete_before)
    // to a stopped target language preserves commits and edits without cold-starting the target.
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_cb = Arc::clone(&zh_slot);
    let ja_factory_calls = Arc::new(Mutex::new(0usize));
    let ja_fc_cb = Arc::clone(&ja_factory_calls);
    let s = Settings {
        languages: vec![Lang::Chinese, Lang::Japanese, Lang::English],
        commit_on_switch: true,
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| match l {
            Lang::Chinese => {
                let (e, st) = MockEngine::new();
                *zh_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            }
            Lang::Japanese => {
                *ja_fc_cb.lock().unwrap() += 1;
                Some(Box::new(MockEngine::new().0))
            }
            Lang::English | Lang::Wubi => None,
        }),
        s,
    );
    let mut composer = Composer::default();
    let mut focused_client = 100u32;
    let mut focused_scope_pid = 100u32;
    let mut context_owner_pid = 100u32;
    let mut suppress_notice = false;

    let mut key_n = Request::new(Op::Key);
    key_n.client = 100;
    key_n.thread = 10;
    key_n.lang = Lang::Chinese;
    key_n.key = Key::new(b'n' as u32, 0, false);
    composer.resets(&key_n);
    assert!(core.key(&key_n.key));
    let zh = zh_slot.lock().unwrap().clone().unwrap();
    zh.lock().unwrap().pending_delete_before = 2;
    // Collect pending edit into Core (simulating an edit produced by a prior engine step) without
    // consuming it yet.
    assert!(core.key(&Key::new(b'a' as u32, 0, false)));
    assert!(core.key(&Key::new(b'n' as u32, 0, false)));
    assert!(zh.lock().unwrap().composing);

    // Same thread switches to stopped Japanese via Op::Language -> commits unfinished preedit +
    // preserves pending commit and delete_before, with 0 Japanese factory calls.
    let mut to_ja = Request::new(Op::Language);
    to_ja.client = 100;
    to_ja.thread = 10;
    to_ja.lang = Lang::Japanese;
    resolve_other_composer(&mut core, &mut composer, &to_ja);
    let reply = handle_language_request(
        &mut core,
        &mut composer,
        &to_ja,
        100,
        100,
        &mut focused_client,
        &mut focused_scope_pid,
        &mut context_owner_pid,
        &mut suppress_notice,
    );
    assert_eq!(*ja_factory_calls.lock().unwrap(), 0);
    assert!(core.running(Lang::Japanese).is_none());
    assert_eq!(reply.commit, "你n");
    assert_eq!(reply.delete_before, 2);
    assert_eq!(reply.lang, Lang::Japanese);
    assert_eq!(reply.icon, "hira");
}

#[test]
fn rejected_sibling_reset_returns_idle_without_leaking_or_consuming_state() {
    let zh_slot: Arc<Mutex<Option<Arc<Mutex<MockState>>>>> = Arc::new(Mutex::new(None));
    let zh_cb = Arc::clone(&zh_slot);
    let s = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| {
            if l == Lang::Chinese {
                let (e, st) = MockEngine::new();
                *zh_cb.lock().unwrap() = Some(st);
                Some(Box::new(e))
            } else {
                None
            }
        }),
        s,
    );
    let mut composer = Composer::default();

    // Thread 10 of PID 500 commits "你" (leaving a pending commit & delete_before in Core)
    // and starts composing "n".
    let mut key_a = Request::new(Op::Key);
    key_a.client = 500;
    key_a.thread = 10;
    key_a.lang = Lang::Chinese;
    key_a.key = Key::new(b'a' as u32, 0, false);
    composer.resets(&key_a);
    let _ = core.engine(Lang::Chinese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();
    zh.lock().unwrap().pending_delete_before = 3;
    assert!(core.key(&key_a.key));

    let mut key_n = Request::new(Op::Key);
    key_n.client = 500;
    key_n.thread = 10;
    key_n.lang = Lang::Chinese;
    key_n.key = Key::new(b'n' as u32, 0, false);
    composer.resets(&key_n);
    assert!(core.key(&key_n.key));
    assert!(zh.lock().unwrap().composing);

    // Sibling thread 11 of PID 500 sends Op::Reset -> rejected!
    let mut sibling_reset = Request::new(Op::Reset);
    sibling_reset.client = 500;
    sibling_reset.thread = 11;
    sibling_reset.lang = Lang::Chinese;
    let authorized = composer.resets(&sibling_reset);
    assert!(!authorized);

    let idle = handle_reset_request(&mut core, authorized, sibling_reset.lang)
        .expect("rejected reset must return immediate idle reply");
    assert!(idle.preedit.is_empty());
    assert!(idle.page.is_empty());
    assert!(idle.commit.is_empty());
    assert_eq!(idle.delete_before, 0);
    assert_eq!(idle.lang, Lang::Chinese);

    // Owning thread 10's composition, pending commit, and pending edit MUST remain intact!
    assert!(zh.lock().unwrap().composing);
    assert_eq!(core.take_commit(), "你");
    assert_eq!(core.take_edit().delete_before, 3);

    // Owning thread 10's own Op::Reset IS authorized and clears composition cleanly.
    let mut own_reset = Request::new(Op::Reset);
    own_reset.client = 500;
    own_reset.thread = 10;
    own_reset.lang = Lang::Chinese;
    let own_auth = composer.resets(&own_reset);
    assert!(own_auth);
    assert!(handle_reset_request(&mut core, own_auth, own_reset.lang).is_none());
    assert!(!zh.lock().unwrap().composing);
}

#[test]
fn op_state_on_stopped_language_suppresses_stale_notice_on_next_key() {
    let factory_calls = Arc::new(Mutex::new(0usize));
    let fc_cb = Arc::clone(&factory_calls);
    let s = Settings {
        languages: vec![Lang::English, Lang::Chinese, Lang::Japanese],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| match l {
            Lang::Japanese => {
                *fc_cb.lock().unwrap() += 1;
                Some(Box::new(MockEngine::new().0))
            }
            Lang::English | Lang::Chinese | Lang::Wubi => None,
        }),
        s,
    );
    let mut composer = Composer::default();
    let mut suppress_notice = false;

    // Op::State switches to stopped Japanese (e.g. tray right-click refresh_menu()) without
    // cold-starting Japanese, and arms `suppress_notice`.
    let mut ja_state = Request::new(Op::State);
    ja_state.lang = Lang::Japanese;
    handle_state_request(&mut core, &mut composer, &ja_state, &mut suppress_notice);
    let state_rep = state_reply(&mut core, false, String::new(), false, &mut suppress_notice);
    assert_eq!(*factory_calls.lock().unwrap(), 0);
    assert!(core.running(Lang::Japanese).is_none());
    assert_eq!(state_rep.lang, Lang::Japanese);
    assert!(state_rep.notice.is_empty());
    assert!(suppress_notice);

    // Next Op::Key consumes the deferred notice before invoking `core.key` so no spurious toast
    // leaks onto the user's first keystroke.
    consume_suppressed_notice(&mut core, &mut suppress_notice);
    assert!(!suppress_notice);
    assert_eq!(*factory_calls.lock().unwrap(), 1);
    let key_rep = state_reply(&mut core, true, String::new(), true, &mut suppress_notice);
    assert!(key_rep.notice.is_empty());
}

#[test]
fn deferred_suppress_notice_does_not_swallow_menu_or_latin_notices() {
    // 1. Stopped CJK FocusIn -> Op::Menu language switch preserves the explicit menu toast.
    let s = Settings {
        languages: vec![Lang::English, Lang::Chinese, Lang::Japanese],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(|l| match l {
            Lang::Chinese | Lang::Japanese => Some(Box::new(MockEngine::new().0)),
            Lang::English | Lang::Wubi => None,
        }),
        s,
    );
    let mut composer = Composer::default();
    let mut focused_client = 0u32;
    let mut focused_scope_pid = 0u32;
    let mut context_owner_pid = 0u32;
    let mut suppress_notice = false;

    let mut zh_focus = Request::new(Op::FocusIn);
    zh_focus.client = 100;
    zh_focus.thread = 10;
    zh_focus.lang = Lang::Chinese;
    let _ = handle_focus_in_request(
        &mut core,
        &mut composer,
        &zh_focus,
        100,
        100,
        &mut focused_client,
        &mut focused_scope_pid,
        &mut context_owner_pid,
        &mut suppress_notice,
    );
    assert!(suppress_notice);
    assert!(core.running(Lang::Chinese).is_none());

    // User picks Japanese from the tray menu (index 2 in [English, Chinese, Japanese]).
    let mut menu_pick_ja = Request::new(Op::Menu);
    menu_pick_ja.lang = Lang::Chinese;
    menu_pick_ja.index = 2;
    assert!(handle_menu_request(
        &mut core,
        &mut composer,
        &menu_pick_ja,
        &mut suppress_notice
    ));
    assert!(!suppress_notice);
    let menu_reply = state_reply(&mut core, false, String::new(), true, &mut suppress_notice);
    assert_eq!(menu_reply.lang, Lang::Japanese);
    assert_eq!(
        menu_reply.notice, "あ (Hiragana)",
        "explicit Op::Menu language switch notice must not be swallowed"
    );

    // 2. Stopped CJK FocusIn -> Op::Latin clears `suppress_notice` before toggling Latin so a
    //    subsequent menu action or key notice is never swallowed.
    core.stop(Lang::Chinese);
    let _ = handle_focus_in_request(
        &mut core,
        &mut composer,
        &zh_focus,
        100,
        100,
        &mut focused_client,
        &mut focused_scope_pid,
        &mut context_owner_pid,
        &mut suppress_notice,
    );
    assert!(suppress_notice);

    let mut zh_latin = Request::new(Op::Latin);
    zh_latin.lang = Lang::Chinese;
    let _ = handle_latin_request(&mut core, &mut composer, &zh_latin, &mut suppress_notice);
    assert!(!suppress_notice);
    let latin_reply = state_reply(&mut core, false, String::new(), true, &mut suppress_notice);
    assert_eq!(latin_reply.icon, "zh-a");
    assert!(latin_reply.notice.is_empty());

    // 3. Lang::English FocusIn clears notice immediately without arming `suppress_notice`, so a
    //    subsequent Op::Menu switch preserves its toast.
    let mut en_focus = Request::new(Op::FocusIn);
    en_focus.client = 100;
    en_focus.thread = 10;
    en_focus.lang = Lang::English;
    let en_reply = handle_focus_in_request(
        &mut core,
        &mut composer,
        &en_focus,
        100,
        100,
        &mut focused_client,
        &mut focused_scope_pid,
        &mut context_owner_pid,
        &mut suppress_notice,
    );
    assert!(!suppress_notice);
    assert!(en_reply.notice.is_empty());

    let mut en_menu_pick_zh = Request::new(Op::Menu);
    en_menu_pick_zh.lang = Lang::English;
    en_menu_pick_zh.index = 1;
    assert!(handle_menu_request(
        &mut core,
        &mut composer,
        &en_menu_pick_zh,
        &mut suppress_notice
    ));
    let zh_menu_reply = state_reply(&mut core, false, String::new(), true, &mut suppress_notice);
    assert_eq!(zh_menu_reply.lang, Lang::Chinese);
    assert!(!zh_menu_reply.notice.is_empty());
}

#[test]
fn stopped_menu_respects_traditional_chinese_setting() {
    for (traditional, expected_label) in [
        (Some(true), "繁 → 简\tCtrl+Shift+F"),
        (Some(false), "简 → 繁\tCtrl+Shift+F"),
        (None, "简 → 繁\tCtrl+Shift+F"),
    ] {
        for lang in [Lang::Chinese, Lang::Wubi] {
            let factory_calls = Arc::new(Mutex::new(0usize));
            let fc_cb = Arc::clone(&factory_calls);
            let s = Settings {
                languages: vec![Lang::English, Lang::Chinese, Lang::Wubi],
                traditional,
                ..Settings::default()
            };
            let mut core = Core::with_default_clock(
                Box::new(move |l| match l {
                    Lang::Chinese | Lang::Wubi => {
                        *fc_cb.lock().unwrap() += 1;
                        Some(Box::new(MockEngine::new().0))
                    }
                    Lang::English | Lang::Japanese => None,
                }),
                s,
            );
            let mut composer = Composer::default();
            let mut focused_client = 0u32;
            let mut focused_scope_pid = 0u32;
            let mut context_owner_pid = 0u32;
            let mut suppress_notice = false;

            let mut focus = Request::new(Op::FocusIn);
            focus.client = 100;
            focus.thread = 10;
            focus.lang = lang;
            let reply = handle_focus_in_request(
                &mut core,
                &mut composer,
                &focus,
                100,
                100,
                &mut focused_client,
                &mut focused_scope_pid,
                &mut context_owner_pid,
                &mut suppress_notice,
            );
            assert_eq!(*factory_calls.lock().unwrap(), 0);
            let switch = reply
                .menu
                .iter()
                .find(|m| m.kind == MenuItemKind::Switch)
                .expect("Chinese/Wubi stopped menu includes switch item");
            assert_eq!(switch.label, expected_label);
        }
    }
}
