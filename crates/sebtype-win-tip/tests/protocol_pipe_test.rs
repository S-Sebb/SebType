//! Verifies TIP-side protocol, `DrawQueue`, `Composer`, and `left_in_field` behavior
//! reused from `sebtype-win-server` without engine dependencies.

#![cfg(feature = "full")]

use sebtype_core::{modifier, Key, Lang, Preedit, Segment};
use sebtype_win_server::protocol::{
    decode_reply, decode_request, encode_reply, encode_request, left_in_field, DrawQueue, Op,
    Reply, Request,
};

#[test]
fn tip_protocol_roundtrip_and_draw_queue() {
    let mut req = Request::new(Op::Candidates);
    req.lang = Lang::Chinese;
    req.index = 6;
    req.count = 80;
    req.client = 4242;
    req.thread = 77;
    req.before = "你好".to_owned();
    req.has_before = true;

    let decoded_req = decode_request(&encode_request(&req)).expect("request round-trip");
    assert_eq!(decoded_req, req);

    let rep = Reply {
        taken: true,
        lang: Lang::Japanese,
        icon: "hira".to_owned(),
        keeps: true,
        list_coming: true,
        has_more: true,
        highlighted: 3,
        page_size: 6,
        ..Reply::default()
    };
    let decoded_rep = decode_reply(&encode_reply(&rep)).expect("reply round-trip");
    assert_eq!(decoded_rep, rep);

    let mut shown = Preedit::default();
    shown.segments.push(Segment::new("ni", false, false));
    let pending = Reply {
        pending: true,
        ..Reply::default()
    };
    assert_eq!(left_in_field(true, &pending, "我", &shown), "我ni");

    let mut q: DrawQueue<u32> = DrawQueue::default();
    let k = |sym: u32, mods: u32, release: bool| {
        let mut r = Request::new(Op::Key);
        r.key = Key::new(sym, mods, release);
        r
    };
    q.ask(100);
    assert!(!q.holds(k(b'n' as u32, 0, false), 1, 110));
    assert!(q.holds(k(b' ' as u32, 0, false), 2, 120));
    assert!(q.holds(k(b'h' as u32, 0, false), 3, 130));
    assert!(!q.holds(k(0xffe1, modifier::SHIFT, false), 4, 135));
    let drained = q.drawn();
    assert_eq!(drained.len(), 2);
    assert_eq!(drained[0].1, 2);
    assert_eq!(drained[1].1, 3);
}
