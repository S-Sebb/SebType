//! Tests for Windows protocol `has_before` round-trip, trusted PID scoping, hybrid TSF
//! surrounding-text forwarding into `sebtype_core::Core`, expanded candidate box, tray/menu/state
//! language handling, and Windows 11 24H2 shell chrome classification.

use std::sync::{Arc, Mutex};

use sebtype_core::{
    Candidate, Core, Engine, Field, Key, Lang, MenuItemKind, Page, Preedit, RecentContext, Segment,
    Settings,
};
use sebtype_win_server::protocol::{
    decode_reply, decode_request, encode_reply, encode_request, Composer, Op, Reply, Request,
};
use sebtype_win_server::server_context::{
    apply_client_scope, apply_request_context, clear_client_scope_on_focus_out,
    clear_stale_context_on_switch, follow_language, handle_latin_request, handle_menu_request,
    handle_state_request, is_shell_host_exe, is_taskbar_window_class, resolve_legacy_wubi_lang,
    resolve_other_composer, should_clear_on_take_over,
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
        st.live_context.clear();
        st.clear_count += 1;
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
    let factory_calls = Arc::new(Mutex::new(0usize));
    let fc_cb = Arc::clone(&factory_calls);
    let s = Settings {
        languages: vec![Lang::Chinese, Lang::English],
        ..Settings::default()
    };
    let mut core = Core::with_default_clock(
        Box::new(move |l| {
            if l == Lang::Chinese {
                *fc_cb.lock().unwrap() += 1;
                Some(Box::new(MockEngine::new().0))
            } else {
                None
            }
        }),
        s,
    );
    apply_client_scope(&mut core, 7001);
    assert!(core.running(Lang::Chinese).is_none());

    let mut focus_in = Request::new(Op::FocusIn);
    focus_in.lang = Lang::Chinese;
    focus_in.before = "冷启动不应发生".to_owned();
    focus_in.has_before = true;
    apply_request_context(&mut core, &focus_in);
    assert_eq!(*factory_calls.lock().unwrap(), 0);
    assert!(core.running(Lang::Chinese).is_none());

    let mut key_req = Request::new(Op::Key);
    key_req.lang = Lang::Chinese;
    key_req.before = "首次按键上下文".to_owned();
    key_req.has_before = true;
    apply_request_context(&mut core, &key_req);
    assert_eq!(*factory_calls.lock().unwrap(), 1);
    assert!(core.running(Lang::Chinese).is_some());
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

    assert_eq!(core.language(), Lang::English);

    // Op::State liveness probe (lang == English) does not change core.language().
    let probe = Request::new(Op::State);
    handle_state_request(&mut core, &mut composer, &probe);
    assert_eq!(core.language(), Lang::English);

    // Op::Latin with Chinese switches core to Chinese and toggles Latin without FocusIn.
    let mut zh_latin = Request::new(Op::Latin);
    zh_latin.lang = Lang::Chinese;
    zh_latin.client = 100;
    zh_latin.thread = 10;
    assert!(handle_latin_request(&mut core, &mut composer, &zh_latin).is_empty());
    assert_eq!(core.language(), Lang::Chinese);
    let zh = zh_slot.lock().unwrap().clone().unwrap();
    assert!(zh.lock().unwrap().latin);
    assert_eq!(core.icon(), "zh-a");

    // Second Op::Latin toggles Chinese back to 中.
    assert!(handle_latin_request(&mut core, &mut composer, &zh_latin).is_empty());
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
    let committed = handle_latin_request(&mut core, &mut composer, &zh_latin);
    assert_eq!(committed, "n");
    assert!(!zh.lock().unwrap().composing);
    assert!(zh.lock().unwrap().latin);
    assert_eq!(core.icon(), "zh-a");

    // Op::State with Japanese populates Japanese menu & icon before any keystroke.
    let mut ja_state = Request::new(Op::State);
    ja_state.lang = Lang::Japanese;
    handle_state_request(&mut core, &mut composer, &ja_state);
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
    assert!(handle_menu_request(&mut core, &mut composer, &ja_menu_pick));
    assert_eq!(core.language(), Lang::Japanese);
    let ja = ja_slot.lock().unwrap().clone().unwrap();
    assert!(ja.lock().unwrap().alternate);
    assert_eq!(core.icon(), "kata");

    // Op::Latin with Japanese toggles Direct (ja-a) and back to Katakana (kata).
    let mut ja_latin = Request::new(Op::Latin);
    ja_latin.lang = Lang::Japanese;
    assert!(handle_latin_request(&mut core, &mut composer, &ja_latin).is_empty());
    assert!(ja.lock().unwrap().latin && core.icon() == "ja-a");
    assert!(handle_latin_request(&mut core, &mut composer, &ja_latin).is_empty());
    assert!(!ja.lock().unwrap().latin && core.icon() == "kata");

    // Legacy TIP (q.lang == English) preserves current core.language().
    let legacy_latin = Request::new(Op::Latin);
    assert_eq!(legacy_latin.lang, Lang::English);
    assert!(handle_latin_request(&mut core, &mut composer, &legacy_latin).is_empty());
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
