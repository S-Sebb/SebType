//! Integration tests for wire-protocol compatibility, `Composer`, `DrawQueue`,
//! `CoreGate` non-blocking refresh/workers, and live Windows named-pipe round-trips.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sebtype_core::{modifier, Candidate, Key, Lang, MenuItem, Preedit, Segment};
use sebtype_win_server::gate::CoreGate;
use sebtype_win_server::protocol::{
    decode_reply, decode_request, encode_reply, encode_request, left_in_field, Composer, DrawQueue,
    Op, Reply, Request,
};

fn key_req() -> Request {
    let mut q = Request::new(Op::Key);
    q.key = Key::new(b'a' as u32, 0, false);
    q
}

#[test]
fn reply_suffix_and_request_backward_compat() {
    let now = Reply {
        commit: "x".to_owned(),
        busy: true,
        forgets: true,
        lang_busy: true,
        forget_error: "segment.db: denied".to_owned(),
        delete_before: 2,
        settings: true,
        updating: true,
        refreshed: true,
        keeps: true,
        pending: true,
        list_coming: true,
        has_more: true,
        highlighted: 14,
        page_size: 6,
        ..Reply::default()
    };

    let full = encode_reply(&now);
    let r = decode_reply(&full).expect("full reply decodes");
    assert_eq!(r.commit, "x");
    assert!(r.busy && r.forgets && r.lang_busy);
    assert_eq!(r.forget_error, now.forget_error);
    assert_eq!(r.delete_before, 2);
    assert!(r.settings && r.updating && r.refreshed && r.keeps && r.pending && r.list_coming);
    assert!(r.has_more);
    assert_eq!(r.highlighted, 14);
    assert_eq!(r.page_size, 6);

    let before849 = &full[..full.len() - 9];
    let e = decode_reply(before849).expect("before #849 decodes");
    assert!(e.list_coming && !e.has_more && e.highlighted == -1 && e.page_size == 0);

    let before694 = &before849[..before849.len() - 1];
    let l = decode_reply(before694).expect("before #694 decodes");
    assert!(l.pending && !l.list_coming);

    let before674 = &before694[..before694.len() - 2];
    let k = decode_reply(before674).expect("before #674 decodes");
    assert!(k.updating && k.refreshed && !k.keeps && !k.pending);

    let before495 = &before674[..before674.len() - 2];
    let u = decode_reply(before495).expect("before #495 decodes");
    assert!(u.settings && !u.updating && !u.refreshed && !u.keeps);

    let before374 = &before495[..before495.len() - 1];
    let b = decode_reply(before374).expect("before #374 decodes");
    assert_eq!(b.delete_before, 2);
    assert!(!b.settings);

    let before376 = &before374[..before374.len() - 4];
    let c = decode_reply(before376).expect("before #376 decodes");
    assert!(c.forgets && c.forget_error == now.forget_error && c.delete_before == 0 && !c.settings);

    let old = &before376[..before376.len() - (2 + 4 + now.forget_error.len())];
    let o = decode_reply(old).expect("before #375 decodes");
    assert_eq!(o.commit, "x");
    assert!(o.busy && !o.forgets && !o.lang_busy && o.forget_error.is_empty() && !o.settings);

    // Cut short within the delete_before i32 suffix must fail decode.
    assert!(decode_reply(&before374[..before374.len() - 1]).is_none());

    // Request backward compatibility
    let mut q = key_req();
    q.before = "今日の記者".to_owned();
    q.thread = 42;
    q.has_before = true;
    let asked = encode_request(&q);
    let d = decode_request(&asked).expect("full request decodes");
    assert_eq!(d.before, q.before);
    assert_eq!(d.key.sym, q.key.sym);
    assert_eq!(d.thread, 42);
    assert!(d.has_before);

    let before815q = &asked[..asked.len() - 1];
    let d815 = decode_request(before815q).expect("before #815 request decodes");
    assert_eq!(d815.before, q.before);
    assert_eq!(d815.thread, 42);
    assert!(!d815.has_before);

    let before674q = &before815q[..before815q.len() - 4];
    let d674 = decode_request(before674q).expect("before #674 request decodes");
    assert_eq!(d674.before, q.before);
    assert_eq!(d674.thread, 0);
    assert!(!d674.has_before);

    let before376q = &before674q[..before674q.len() - 4 - q.before.len()];
    let d376 = decode_request(before376q).expect("before #376 request decodes");
    assert!(d376.before.is_empty() && !d376.has_before);

    // Empty before with has_before=true must round-trip distinctly from has_before=false.
    let mut empty_field = Request::new(Op::FocusIn);
    empty_field.before.clear();
    empty_field.has_before = true;
    let decoded_empty = decode_request(&encode_request(&empty_field)).expect("empty field decodes");
    assert_eq!(decoded_empty.op, Op::FocusIn);
    assert!(decoded_empty.before.is_empty());
    assert!(decoded_empty.has_before);
}

#[test]
fn wire_layout_matches_cpp_exact_bytes() {
    // Verify exact C++ protocol.h wire representation for a known Request so x64/x86 sebtype.dll
    // interop is guaranteed byte-for-byte.
    let mut q = Request::new(Op::Key);
    q.key = Key::new(0x0061, modifier::SHIFT, false);
    q.index = -1;
    q.next = true;
    q.lang = Lang::Chinese;
    q.learning = false;
    q.client = 0x1234_5678;
    q.before = "hi".to_owned();
    q.thread = 9;
    q.has_before = true;
    q.count = 0;

    let bytes = encode_request(&q);
    let mut expected = Vec::new();
    expected.extend_from_slice(&0u32.to_le_bytes()); // Op::Key = 0
    expected.extend_from_slice(&0x0061u32.to_le_bytes()); // key.sym
    expected.extend_from_slice(&1u32.to_le_bytes()); // key.mods = Shift
    expected.push(0); // key.release = false
    expected.extend_from_slice(&(-1i32).to_le_bytes()); // index = -1
    expected.push(1); // next = true
    expected.extend_from_slice(&1u32.to_le_bytes()); // Lang::Chinese = 1
    expected.push(0); // learning = false
    expected.extend_from_slice(&0x1234_5678u32.to_le_bytes()); // client
    expected.extend_from_slice(&2u32.to_le_bytes()); // before.len()
    expected.extend_from_slice(b"hi"); // before
    expected.extend_from_slice(&9u32.to_le_bytes()); // thread
    expected.push(1); // has_before = true
                      // count == 0 is omitted on the wire (matching protocol.h `if (r.count != 0) w.i32(r.count)`)
    assert_eq!(bytes, expected);

    // When count != 0, 4 extra bytes follow.
    q.count = 40;
    let bytes_with_count = encode_request(&q);
    expected.extend_from_slice(&40i32.to_le_bytes());
    assert_eq!(bytes_with_count, expected);

    // When password == true, count (4 bytes) + password (1 byte) follow, while password == false
    // omits the trailing byte for wire backward compatibility.
    q.password = true;
    let bytes_with_password = encode_request(&q);
    expected.push(1);
    assert_eq!(bytes_with_password, expected);
    let dec_pwd = decode_request(&bytes_with_password).expect("password request decodes");
    assert_eq!(dec_pwd.count, 40);
    assert!(dec_pwd.password);

    let mut pwd_only = Request::new(Op::FocusIn);
    pwd_only.learning = false;
    pwd_only.password = true;
    let dec_pwd_only = decode_request(&encode_request(&pwd_only)).expect("password-only decodes");
    assert_eq!(dec_pwd_only.count, 0);
    assert!(dec_pwd_only.password);
    assert!(!dec_pwd_only.learning);

    // Unknown op codes from newer clients decode gracefully instead of dropping the connection.
    let mut future = Request::new(Op::Unknown(99));
    future.lang = Lang::Chinese;
    let decoded = decode_request(&encode_request(&future)).expect("unknown op decodes");
    assert_eq!(decoded.op, Op::Unknown(99));
    assert_eq!(decoded.lang, Lang::Chinese);

    // Lang::Wubi encodes as 3 in both Request and Reply.
    let mut wb_req = Request::new(Op::Language);
    wb_req.lang = Lang::Wubi;
    let wb_decoded = decode_request(&encode_request(&wb_req)).expect("wubi request decodes");
    assert_eq!(wb_decoded.lang, Lang::Wubi);
    let wb_reply = Reply {
        lang: Lang::Wubi,
        icon: "wb".to_owned(),
        ..Reply::default()
    };
    let wb_reply_dec = decode_reply(&encode_reply(&wb_reply)).expect("wubi reply decodes");
    assert_eq!(wb_reply_dec.lang, Lang::Wubi);
    assert_eq!(wb_reply_dec.icon, "wb");
}

#[test]
fn refresh_only_for_the_typing_app() {
    let mut c = Composer::default();
    let mut k = Request::new(Op::Key);
    let mut mine = Request::new(Op::Refresh);
    let mut other = Request::new(Op::Refresh);
    let mut other_window = Request::new(Op::Refresh);
    let mut reset = Request::new(Op::Reset);
    let mut same_thread_reset = Request::new(Op::Reset);
    let mut proc_reset = Request::new(Op::Reset);
    let mut other_client_reset = Request::new(Op::Reset);
    k.client = 1;
    mine.client = 1;
    other_window.client = 1;
    reset.client = 1;
    same_thread_reset.client = 1;
    proc_reset.client = 1;
    other_client_reset.client = 2;
    other.client = 2;
    k.thread = 10;
    mine.thread = 10;
    other_window.thread = 11;
    reset.thread = 11;
    same_thread_reset.thread = 10;
    proc_reset.thread = 0;
    other_client_reset.thread = 0;

    c.resets(&k);
    assert!(c.resets(&mine));
    assert!(!c.resets(&other));
    assert!(!c.resets(&other_window));
    assert!(!c.resets(&reset));
    assert!(c.resets(&same_thread_reset));
    assert!(c.resets(&proc_reset));
    assert!(!c.resets(&other_client_reset));

    let mut a = Request::new(Op::Key);
    let mut b = Request::new(Op::Key);
    let mut a_out = Request::new(Op::FocusOut);
    let mut b_out = Request::new(Op::FocusOut);
    let mut b_other_window_out = Request::new(Op::FocusOut);
    a.client = 1;
    a_out.client = 1;
    b.client = 2;
    b_out.client = 2;
    b_other_window_out.client = 2;
    a.thread = 10;
    a_out.thread = 10;
    b.thread = 20;
    b_out.thread = 20;
    b_other_window_out.thread = 21;

    assert!(!c.takes_over(&a));
    c.resets(&a);
    assert!(c.resets(&a_out));

    // A typed ni; B types h before A's FocusOut comes.
    assert!(c.takes_over(&b));
    c.resets(&b);
    assert!(!c.takes_over(&b));
    assert!(!c.resets(&a_out));
    assert!(!c.resets(&b_other_window_out));
    assert!(c.resets(&b_out));

    let mut ni = Preedit::default();
    ni.segments.push(Segment::new("ni", false, false));
    let not_typing = Reply {
        pending: true,
        ..Reply::default()
    };
    assert_eq!(left_in_field(true, &not_typing, "", &ni), "ni");
    let typing = Reply {
        commit: "你".to_owned(),
        ..Reply::default()
    };
    assert_eq!(left_in_field(true, &typing, "", &ni), "你");
    assert_eq!(left_in_field(false, &typing, "我", &ni), "我ni");
    assert_eq!(left_in_field(true, &typing, "我", &ni), "我你");
    assert_eq!(left_in_field(true, &not_typing, "我", &ni), "我ni");

    // Late key-up from A after B began typing is ignored.
    let mut a_up = a.clone();
    let mut b_up = b.clone();
    a_up.key.release = true;
    b_up.key.release = true;
    assert!(c.ignores(&a_up));
    assert!(!c.ignores(&b_up));
    assert!(!c.ignores(&a));
    assert!(c.resets(&b_out));

    // B's FocusIn in another language drops what A types.
    c.resets(&a);
    assert!(c.resets(&a_out));
    c.drop_owner();
    assert!(!c.resets(&a_out));
    assert!(!c.resets(&b_out));

    // Language switch ownership checks.
    let mut a_lang = Request::new(Op::Language);
    let mut b_lang = Request::new(Op::Language);
    a_lang.client = 1;
    a_lang.thread = 10;
    b_lang.client = 2;
    b_lang.thread = 20;
    c.resets(&a);
    assert!(c.mine(&a_lang));
    assert!(!c.mine(&b_lang));
    c.drop_owner();
    assert!(!c.mine(&a_lang));
    assert!(!c.resets(&a_out));
    assert_eq!(left_in_field(true, &not_typing, "", &ni), "ni");
}

#[test]
fn keys_wait_for_the_drawing() {
    let mut d: DrawQueue<i32> = DrawQueue::default();
    let k = |sym: u32, release: bool| {
        let mut q = Request::new(Op::Key);
        q.key = Key::new(sym, 0, release);
        q
    };

    assert!(!d.holds(k(b' ' as u32, false), 0, 100));
    d.ask(100);
    assert!(!d.holds(k(b'n' as u32, false), 1, 110));
    assert!(!d.holds(k(b'n' as u32, true), 2, 110));
    assert!(d.holds(k(b' ' as u32, false), 3, 120));
    assert!(d.holds(k(b' ' as u32, true), 4, 125));
    assert!(d.holds(k(b'h' as u32, false), 5, 130));
    assert!(!d.holds(k(0xffe1, false), 6, 135)); // Shift stays the app's

    assert!(!DrawQueue::<i32>::acts_on_list(&Key::new(
        b'a' as u32,
        0,
        false
    )));
    assert!(DrawQueue::<i32>::acts_on_list(&Key::new(
        b'1' as u32,
        0,
        false
    )));
    assert!(DrawQueue::<i32>::acts_on_list(&Key::new(0xffb1, 0, false)));
    assert!(DrawQueue::<i32>::acts_on_list(&Key::new(0xff56, 0, false)));
    assert!(!DrawQueue::<i32>::acts_on_list(&Key::new(
        b' ' as u32,
        modifier::CTRL,
        false
    )));

    let keys = d.drawn();
    assert_eq!(keys.len(), 3);
    assert_eq!(keys[0].0.key.sym, b' ' as u32);
    assert_eq!(keys[0].1, 3);
    assert!(keys[1].0.key.release);
    assert_eq!(keys[2].0.key.sym, b'h' as u32);
    assert_eq!(keys[2].1, 5);
    assert!(!d.pending && d.keys.is_empty());
    assert!(!d.holds(k(b' ' as u32, false), 7, 140));

    // Wraparound at tick 0
    d.ask(0);
    assert!(d.holds(k(b' ' as u32, false), 8, 0));
    assert!(!d.expired(999));
    assert!(d.expired(1000));
    assert!(!d.holds(k(b'n' as u32, false), 9, 1000));
}

#[test]
fn core_gate_nonblocking_refresh_and_later_worker() {
    let started = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let runs = Arc::new(AtomicUsize::new(0));

    let s_cb = Arc::clone(&started);
    let r_cb = Arc::clone(&release);
    let runs_cb = Arc::clone(&runs);

    let state = Arc::new(Mutex::new(0u32));
    let gate = CoreGate::new(state, move |val, suggest, warm| {
        if !suggest && warm == Lang::English {
            return;
        }
        *val += 1;
        runs_cb.fetch_add(1, Ordering::SeqCst);
        {
            let mut g = s_cb.0.lock().unwrap();
            *g = true;
            s_cb.1.notify_all();
        }
        let mut rg = r_cb.0.lock().unwrap();
        let (rg2, _) = r_cb
            .1
            .wait_timeout_while(rg, Duration::from_secs(5), |done| !*done)
            .unwrap();
        rg = rg2;
        drop(rg);
    });

    gate.later(true, Lang::Japanese);
    {
        let mut g = started.0.lock().unwrap();
        let (g2, _) = started
            .1
            .wait_timeout_while(g, Duration::from_secs(2), |s| !*s)
            .unwrap();
        assert!(*g2, "worker should start later() work");
        g = g2;
        drop(g);
    }

    // Modern TIP Refresh (thread != 0) does NOT block while worker holds core.
    let mut refresh = Request::new(Op::Refresh);
    refresh.thread = 99;
    let t0 = Instant::now();
    assert!(gate.enter(&refresh).is_none());
    assert!(t0.elapsed() < Duration::from_millis(100));

    // Legacy TIP Refresh (thread == 0) waits until worker releases core.
    let release_bg = Arc::clone(&release);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        let mut rg = release_bg.0.lock().unwrap();
        *rg = true;
        release_bg.1.notify_all();
    });
    let legacy_refresh = Request::new(Op::Refresh);
    let t1 = Instant::now();
    let guard = gate.enter(&legacy_refresh);
    assert!(guard.is_some());
    assert!(t1.elapsed() >= Duration::from_millis(80));
    assert_eq!(*guard.unwrap(), 1);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[test]
fn decode_reply_rejects_counts_exceeding_caps() {
    let mut at_seg_cap = Reply::default();
    at_seg_cap.preedit.segments = vec![Segment::new("a", false, false); 1024];
    assert_eq!(
        decode_reply(&encode_reply(&at_seg_cap))
            .expect("1024 segments allowed")
            .preedit
            .segments
            .len(),
        1024
    );

    let mut over_seg_cap = Reply::default();
    over_seg_cap.preedit.segments = vec![Segment::new("a", false, false); 1025];
    assert!(decode_reply(&encode_reply(&over_seg_cap)).is_none());

    let mut over_item_cap = Reply::default();
    over_item_cap.page.items = vec![Candidate::default(); 1025];
    assert!(decode_reply(&encode_reply(&over_item_cap)).is_none());

    let mut over_label_cap = Reply::default();
    over_label_cap.page.labels = vec!["1".to_owned(); 1025];
    assert!(decode_reply(&encode_reply(&over_label_cap)).is_none());

    let at_menu_cap = Reply {
        menu: vec![MenuItem::default(); 64],
        ..Reply::default()
    };
    assert_eq!(
        decode_reply(&encode_reply(&at_menu_cap))
            .expect("64 menu items allowed")
            .menu
            .len(),
        64
    );

    let over_menu_cap = Reply {
        menu: vec![MenuItem::default(); 65],
        ..Reply::default()
    };
    assert!(decode_reply(&encode_reply(&over_menu_cap)).is_none());
}

#[cfg(windows)]
mod win_pipe_tests {
    use super::*;
    use sebtype_win_server::pipe::{
        call_named, client_gone, connect_named, create_pipe_instance, pipe_name_string,
        serve_connection, Guarded,
    };
    use std::sync::atomic::{AtomicBool, AtomicI32};

    const ERROR_TIMEOUT: u32 = 1460;
    const ERROR_PIPE_CONNECTED: u32 = 535;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
        fn GetLastError() -> u32;
        fn ConnectNamedPipe(pipe: *mut std::ffi::c_void, overlapped: *mut std::ffi::c_void) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn pipe_name_format_matches_windows_convention() {
        let name = pipe_name_string();
        assert!(
            name.starts_with(r"\\.\pipe\SebType."),
            "unexpected pipe name: {name}"
        );
        let rest = &name[r"\\.\pipe\SebType.".len()..];
        let (session, user) = rest.split_once('.').expect("session.user separator");
        assert!(session.parse::<u32>().is_ok(), "numeric session id");
        assert!(!user.is_empty(), "non-empty username");
        assert!(
            user.starts_with("S-1-"),
            "expected user SID starting with S-1-, got: {user}"
        );
    }

    #[test]
    fn server_restart_with_orphaned_client_handle_and_security_descriptor_roundtrip() {
        // SAFETY: `GetCurrentProcessId` is a lock-free Win32 query with no preconditions.
        let pid = unsafe { GetCurrentProcessId() };
        let test_pipe = format!(r"\\.\pipe\SebType.Test.{pid}.restart");
        let pipe_w = to_wide(&test_pipe);

        let initial = create_pipe_instance(&pipe_w, true);
        assert!(
            initial.is_valid(),
            "initial pipe with security descriptor created"
        );

        let initial_srv = thread::spawn(move || {
            let initial = initial;
            // SAFETY: `initial.0` is a valid named-pipe server handle owned by this thread.
            let connected = unsafe {
                ConnectNamedPipe(initial.0, std::ptr::null_mut()) != 0
                    || GetLastError() == ERROR_PIPE_CONNECTED
            };
            assert!(connected, "initial client connected");
            // Close the server side directly to simulate TerminateProcess/crash while an app
            // still holds an open kept client pipe handle.
            unsafe { CloseHandle(initial.0) };
        });

        let orphaned_client =
            connect_named(&pipe_w, 1000).expect("PIPE_CLIENT_ACCESS connects to secured pipe");
        initial_srv.join().unwrap();

        // While `orphaned_client` stays open, a restarted server must still be able to create a
        // new pipe instance on the same name (no `FILE_FLAG_FIRST_PIPE_INSTANCE`).
        let restarted = create_pipe_instance(&pipe_w, true);
        assert!(
            restarted.is_valid(),
            "restarted server can create pipe while orphaned client handle stays open"
        );

        let restarted_srv = thread::spawn(move || {
            // SAFETY: `restarted.0` is a valid named-pipe server handle owned by this thread.
            let connected = unsafe {
                ConnectNamedPipe(restarted.0, std::ptr::null_mut()) != 0
                    || GetLastError() == ERROR_PIPE_CONNECTED
            };
            assert!(connected, "client connected to restarted secured pipe");
            serve_connection(restarted, |_q, out| {
                let r = Reply {
                    taken: true,
                    ..Reply::default()
                };
                *out = encode_reply(&r);
                false
            });
        });

        let reply = call_named(&pipe_w, &Request::new(Op::State), 1000, 1000)
            .expect("PIPE_CLIENT_ACCESS connects to restarted secured pipe");
        assert!(reply.taken);
        restarted_srv.join().unwrap();

        // SAFETY: `orphaned_client.0` was returned by `connect_named` and is exclusively owned here.
        unsafe { CloseHandle(orphaned_client.0) };
    }

    #[test]
    fn live_named_pipe_guarded_and_core_gate() {
        // SAFETY: `GetCurrentProcessId` is a lock-free Win32 query with no preconditions.
        let pid = unsafe { GetCurrentProcessId() };
        let test_pipe = format!(r"\\.\pipe\SebType.Test.{pid}.1");
        let pipe_w = to_wide(&test_pipe);

        let hang = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let keys = Arc::new(AtomicI32::new(0));
        let resets = Arc::new(AtomicI32::new(0));
        let gone = Arc::new(AtomicI32::new(0));
        let cleared = Arc::new(AtomicI32::new(0));
        let connections = Arc::new(AtomicI32::new(0));
        let close_after = Arc::new(AtomicBool::new(false));
        let older = Arc::new(AtomicBool::new(false));
        let slow_later = Arc::new(AtomicBool::new(false));

        let later_started = Arc::new((Mutex::new(false), Condvar::new()));
        let later_done = Arc::new((Mutex::new(false), Condvar::new()));

        let ls_cb = Arc::clone(&later_started);
        let ld_cb = Arc::clone(&later_done);
        let gate = Arc::new(CoreGate::new(
            Arc::new(Mutex::new(Composer::default())),
            move |_, suggest, _| {
                if !suggest {
                    return;
                }
                {
                    let mut g = ls_cb.0.lock().unwrap();
                    *g = true;
                    ls_cb.1.notify_all();
                }
                let mut dg = ld_cb.0.lock().unwrap();
                let (dg2, _) = ld_cb
                    .1
                    .wait_timeout_while(dg, Duration::from_secs(5), |done| !*done)
                    .unwrap();
                dg = dg2;
                *dg = false;
            },
        ));

        // Spawn test pipe server loop.
        let srv_pipe_w = pipe_w.clone();
        let srv_hang = Arc::clone(&hang);
        let srv_stop = Arc::clone(&stop);
        let srv_keys = Arc::clone(&keys);
        let srv_resets = Arc::clone(&resets);
        let srv_gone = Arc::clone(&gone);
        let srv_cleared = Arc::clone(&cleared);
        let srv_conns = Arc::clone(&connections);
        let srv_close_after = Arc::clone(&close_after);
        let srv_older = Arc::clone(&older);
        let srv_slow_later = Arc::clone(&slow_later);
        let srv_gate = Arc::clone(&gate);

        let srv_handle = thread::spawn(move || {
            let mut pipe = create_pipe_instance(&srv_pipe_w, false);
            while !srv_stop.load(Ordering::Relaxed) {
                // SAFETY: `pipe.0` is a valid named-pipe server handle owned by this loop.
                let connected = unsafe {
                    ConnectNamedPipe(pipe.0, std::ptr::null_mut()) != 0
                        || GetLastError() == ERROR_PIPE_CONNECTED
                };
                if connected {
                    let next = create_pipe_instance(&srv_pipe_w, false);
                    srv_conns.fetch_add(1, Ordering::SeqCst);
                    if srv_stop.load(Ordering::Relaxed) {
                        // SAFETY: `pipe.0` is closed once on shutdown before replacing with `next`.
                        unsafe { CloseHandle(pipe.0) };
                        pipe = next;
                        break;
                    }
                    let c_hang = Arc::clone(&srv_hang);
                    let c_stop = Arc::clone(&srv_stop);
                    let c_keys = Arc::clone(&srv_keys);
                    let c_resets = Arc::clone(&srv_resets);
                    let c_gone = Arc::clone(&srv_gone);
                    let c_cleared = Arc::clone(&srv_cleared);
                    let c_close_after = Arc::clone(&srv_close_after);
                    let c_older = Arc::clone(&srv_older);
                    let c_slow_later = Arc::clone(&srv_slow_later);
                    let c_gate = Arc::clone(&srv_gate);
                    thread::spawn(move || {
                        serve_connection(pipe, |q, out| {
                            if q.op == Op::Key {
                                c_keys.fetch_add(1, Ordering::SeqCst);
                            }
                            if q.op == Op::Reset {
                                c_resets.fetch_add(1, Ordering::SeqCst);
                            }
                            while c_hang.load(Ordering::Relaxed) && !c_stop.load(Ordering::Relaxed)
                            {
                                thread::sleep(Duration::from_millis(10));
                            }
                            let mut r = Reply::default();
                            if client_gone(pipe) {
                                c_gone.fetch_add(1, Ordering::SeqCst);
                            } else if let Some(mut comp) = c_gate.enter(q) {
                                if comp.resets(q) {
                                    c_cleared.fetch_add(1, Ordering::SeqCst);
                                }
                                r.refreshed = q.op == Op::Refresh;
                            } else {
                                r.pending = true;
                            }
                            r.taken = true;
                            let is_older = c_older.load(Ordering::Relaxed);
                            r.keeps = !is_older;
                            *out = encode_reply(&r);
                            c_gate.later(
                                q.op == Op::Key && c_slow_later.load(Ordering::Relaxed),
                                Lang::English,
                            );
                            !c_close_after.load(Ordering::Relaxed) && !is_older
                        });
                    });
                    pipe = next;
                } else {
                    // SAFETY: `ConnectNamedPipe` failed; close the unused pipe handle before recreating.
                    unsafe { CloseHandle(pipe.0) };
                    pipe = create_pipe_instance(&srv_pipe_w, false);
                }
            }
            if pipe.is_valid() {
                // SAFETY: Closes the final unaccepted pipe instance before the server thread exits.
                unsafe { CloseHandle(pipe.0) };
            }
        });

        thread::sleep(Duration::from_millis(100));

        let g = Guarded::with_pipe_name(pipe_w.clone(), 500, 300, 50, pid);
        let timed = |guarded: &Guarded, op: Op| -> (u128, Result<Reply, u32>) {
            let mut q = key_req();
            q.op = op;
            let start = Instant::now();
            let res = guarded.call(q);
            (start.elapsed().as_millis(), res)
        };

        let (_, res) = timed(&g, Op::Key);
        assert!(res.is_ok() && !g.down() && gone.load(Ordering::SeqCst) == 0);

        // Next 10 keys reuse the same kept connection (#674).
        let took = connections.load(Ordering::SeqCst);
        let reached_before = keys.load(Ordering::SeqCst);
        for _ in 0..10 {
            assert!(timed(&g, Op::Key).1.is_ok());
        }
        assert_eq!(connections.load(Ordering::SeqCst), took);
        assert_eq!(keys.load(Ordering::SeqCst), reached_before + 10);

        // Older server (keeps == false) closes after each reply.
        older.store(true, Ordering::SeqCst);
        let took = connections.load(Ordering::SeqCst);
        let reached_before = keys.load(Ordering::SeqCst);
        assert!(timed(&g, Op::Key).1.is_ok());
        assert!(timed(&g, Op::Key).1.is_ok());
        older.store(false, Ordering::SeqCst);
        assert!(timed(&g, Op::Key).1.is_ok());
        assert_eq!(connections.load(Ordering::SeqCst), took + 2);
        assert_eq!(keys.load(Ordering::SeqCst), reached_before + 3);

        // Server closing a kept connection is transparently replaced without duplicating requests.
        close_after.store(true, Ordering::SeqCst);
        assert!(timed(&g, Op::Key).1.is_ok());
        close_after.store(false, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(50));
        let took = connections.load(Ordering::SeqCst);
        let reached_before = keys.load(Ordering::SeqCst);
        assert!(timed(&g, Op::Key).1.is_ok());
        assert!(timed(&g, Op::Key).1.is_ok());
        assert_eq!(connections.load(Ordering::SeqCst), took + 1);
        assert_eq!(keys.load(Ordering::SeqCst), reached_before + 2);

        // Slow post-reply work on CoreGate: modern Refresh returns pending immediately,
        // next key waits for worker, legacy Refresh (thread == 0) waits too (#674).
        let wait_later_started = || {
            let mut sg = later_started.0.lock().unwrap();
            let (sg2, _) = later_started
                .1
                .wait_timeout_while(sg, Duration::from_secs(2), |s| !*s)
                .unwrap();
            assert!(*sg2, "later work started");
            sg = sg2;
            *sg = false;
        };

        slow_later.store(true, Ordering::SeqCst);
        assert!(timed(&g, Op::Key).1.is_ok());
        slow_later.store(false, Ordering::SeqCst);
        wait_later_started();

        let t0 = Instant::now();
        let refreshed = g.call(Request::new(Op::Refresh)).expect("refresh succeeds");
        let refresh_ms = t0.elapsed().as_millis();
        assert!(refreshed.pending && !refreshed.refreshed);
        assert!(refresh_ms < 100, "refresh took {refresh_ms} ms");

        let ld_release = Arc::clone(&later_done);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            let mut dg = ld_release.0.lock().unwrap();
            *dg = true;
            ld_release.1.notify_all();
        });
        let (key_ms, key_res) = timed(&g, Op::Key);
        assert!(key_res.is_ok() && key_ms < 450);

        slow_later.store(true, Ordering::SeqCst);
        assert!(timed(&g, Op::Key).1.is_ok());
        slow_later.store(false, Ordering::SeqCst);
        wait_later_started();
        let ld_release2 = Arc::clone(&later_done);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            let mut dg = ld_release2.0.lock().unwrap();
            *dg = true;
            ld_release2.1.notify_all();
        });
        let start_legacy = Instant::now();
        let mut older674 = Request::new(Op::Refresh);
        older674.client = pid;
        let legacy_r = call_named(&pipe_w, &older674, 1000, 1000).expect("legacy refresh ok");
        assert!(!legacy_r.pending && start_legacy.elapsed().as_millis() >= 150);

        // Server hangs: first key waits reply_ms, next 20 fail immediately without reaching server.
        hang.store(true, Ordering::SeqCst);
        let (ms, res) = timed(&g, Op::Key);
        assert_eq!(res.unwrap_err(), ERROR_TIMEOUT);
        assert!(ms >= 450 && g.down());
        let reached = keys.load(Ordering::SeqCst);
        let mut slowest = 0u128;
        for _ in 0..20 {
            let (m, r) = timed(&g, Op::Key);
            assert_eq!(r.unwrap_err(), ERROR_TIMEOUT);
            slowest = slowest.max(m);
            thread::sleep(Duration::from_millis(20));
        }
        assert!(slowest <= 100 && keys.load(Ordering::SeqCst) == reached);

        // Server recovers: server saw gone client, Guarded sends Reset then delivers key.
        hang.store(false, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(350));
        assert!(gone.load(Ordering::SeqCst) >= 1);
        let before_resets = resets.load(Ordering::SeqCst);
        let went_before = gone.load(Ordering::SeqCst);
        let cleared_before = cleared.load(Ordering::SeqCst);
        let (_, res) = timed(&g, Op::Key);
        assert!(res.is_ok() && !g.down());
        assert_eq!(keys.load(Ordering::SeqCst), reached + 1);
        assert_eq!(resets.load(Ordering::SeqCst), before_resets + 1);
        assert_eq!(gone.load(Ordering::SeqCst), went_before);
        assert_eq!(cleared.load(Ordering::SeqCst), cleared_before + 1);

        // Two apps: A times out, B types after recovery, A probes with Reset -> must keep B's typing!
        {
            let a = Guarded::with_pipe_name(pipe_w.clone(), 500, 300, 50, 1);
            let b = Guarded::with_pipe_name(pipe_w.clone(), 500, 300, 50, 2);
            assert!(timed(&a, Op::Key).1.is_ok());
            hang.store(true, Ordering::SeqCst);
            assert!(timed(&a, Op::Key).1.is_err() && a.down());
            hang.store(false, Ordering::SeqCst);
            assert!(timed(&b, Op::Key).1.is_ok());
            thread::sleep(Duration::from_millis(350));
            let b_resets = resets.load(Ordering::SeqCst);
            let b_cleared = cleared.load(Ordering::SeqCst);
            assert!(timed(&a, Op::Ready).1.is_ok());
            assert_eq!(resets.load(Ordering::SeqCst), b_resets + 1);
            assert_eq!(cleared.load(Ordering::SeqCst), b_cleared);
        }

        // Server hangs then disappears: Guarded clears `down` so a new server can be started.
        hang.store(true, Ordering::SeqCst);
        assert!(timed(&g, Op::Key).1.is_err() && g.down());
        stop.store(true, Ordering::SeqCst);
        let _ = call_named(&pipe_w, &Request::new(Op::State), 0, 50);
        let _ = srv_handle.join();
        thread::sleep(Duration::from_millis(350));
        let (_, res) = timed(&g, Op::Key);
        assert!(res.is_err() && res.unwrap_err() != ERROR_TIMEOUT && !g.down());
    }
}

#[test]
fn learned_flags_are_an_optional_page_order_suffix() {
    let mut reply = Reply {
        page_size: 9,
        ..Reply::default()
    };
    reply.page.items = vec![
        Candidate::new("中"),
        Candidate::new("国"),
        Candidate::new("人"),
    ];
    let legacy = encode_reply(&reply);
    assert!(legacy.ends_with(&9i32.to_le_bytes()));
    assert!(decode_reply(&legacy)
        .unwrap()
        .page
        .items
        .iter()
        .all(|c| !c.learned));

    reply.page.items[0].learned = true;
    reply.page.items[2].learned = true;
    let bytes = encode_reply(&reply);
    assert_eq!(
        bytes.split_at(legacy.len()),
        (legacy.as_slice(), &[1, 0, 1][..])
    );
    let decoded = decode_reply(&bytes).unwrap();
    assert_eq!(decoded.page_size, 9);
    assert_eq!(decoded.page.items, reply.page.items);
    assert!(decode_reply(&bytes[..bytes.len() - 1]).is_none());
}
