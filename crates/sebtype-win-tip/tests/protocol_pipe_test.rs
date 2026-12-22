// Verifies TIP-side protocol, DrawQueue, Composer, and left_in_field behavior (reused from
// sebtype-win-server without engine dependencies, matching windows/test/pipe_test.cpp).
// Apache-2.0, SebType.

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

    let mut rep = Reply::default();
    rep.taken = true;
    rep.lang = Lang::Japanese;
    rep.icon = "hira".to_owned();
    rep.keeps = true;
    rep.list_coming = true;
    rep.has_more = true;
    rep.highlighted = 3;
    rep.page_size = 6;
    let decoded_rep = decode_reply(&encode_reply(&rep)).expect("reply round-trip");
    assert_eq!(decoded_rep, rep);

    let mut shown = Preedit::default();
    shown.segments.push(Segment::new("ni", false, false));
    let mut pending = Reply::default();
    pending.pending = true;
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
