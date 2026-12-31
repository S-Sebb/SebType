// Unit tests for SebType's Apache-2.0 XIM wire helpers and protocol state machine.
// Apache-2.0, SebType.
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use sebtype_core::{keysym, modifier, Lang};
use sebtype_linux_im::app::{AppOptions, PanelUpdate, SebTypeApp};
use sebtype_linux_im::ui::x11_popup::CaretRect;
use sebtype_linux_im::xim_server::{xim, XimProtocol, XimTransportSink};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScopedTempDir {
    path: PathBuf,
}

impl ScopedTempDir {
    fn new() -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("sebtype-xim-test-{}-{seq}", std::process::id()));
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

#[derive(Clone)]
struct SentPacket {
    #[allow(dead_code)]
    client_id: u32,
    bytes: Vec<u8>,
}

impl SentPacket {
    fn opcode(&self) -> u8 {
        self.bytes.first().copied().unwrap_or(0)
    }

    fn payload(&self, order: xim::ByteOrder) -> xim::WireReader<'_> {
        if self.bytes.len() <= 4 {
            xim::WireReader::new(&[], order)
        } else {
            xim::WireReader::new(&self.bytes[4..], order)
        }
    }
}

struct MockXimSinkState {
    sent: Vec<SentPacket>,
    closed_clients: Vec<u32>,
    app_by_window: HashMap<u32, String>,
    keymap: HashMap<u8, u32>,
    popup_updates: Vec<(PanelUpdate, CaretRect)>,
    repositions: Vec<CaretRect>,
    popup_hides: i32,
    popup_hide_notices: i32,
    resolve_client_app_calls: i32,
    on_popup_update_hook: Option<Rc<dyn Fn()>>,
}

struct MockXimSink {
    st: RefCell<MockXimSinkState>,
}

impl MockXimSink {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            st: RefCell::new(MockXimSinkState {
                sent: Vec::new(),
                closed_clients: Vec::new(),
                app_by_window: HashMap::new(),
                keymap: HashMap::new(),
                popup_updates: Vec::new(),
                repositions: Vec::new(),
                popup_hides: 0,
                popup_hide_notices: 0,
                resolve_client_app_calls: 0,
                on_popup_update_hook: None,
            }),
        })
    }

    fn seed_default_keymap(&self) {
        let mut st = self.st.borrow_mut();
        for i in 0..26u8 {
            st.keymap.insert(10 + i, (b'a' + i) as u32);
        }
        st.keymap.insert(65, keysym::SPACE);
        st.keymap.insert(36, keysym::RETURN);
        st.keymap.insert(50, keysym::SHIFT_L);
        st.keymap.insert(22, keysym::BACK_SPACE);
    }

    fn code_for_char(c: char) -> u8 {
        match c {
            'a'..='z' => 10 + (c as u8 - b'a'),
            ' ' => 65,
            '\n' => 36,
            _ => 0,
        }
    }
}

impl XimTransportSink for MockXimSink {
    fn send_packet(&self, client_id: u32, packet: &[u8]) {
        self.st.borrow_mut().sent.push(SentPacket {
            client_id,
            bytes: packet.to_vec(),
        });
    }

    fn close_client(&self, client_id: u32) {
        self.st.borrow_mut().closed_clients.push(client_id);
    }

    fn resolve_client_app(&self, client_window: u32, focus_window: u32) -> String {
        let mut st = self.st.borrow_mut();
        st.resolve_client_app_calls += 1;
        if let Some(a) = st.app_by_window.get(&client_window) {
            return a.clone();
        }
        if let Some(a) = st.app_by_window.get(&focus_window) {
            return a.clone();
        }
        String::new()
    }

    fn resolve_caret_rect(
        &self,
        target_window: u32,
        has_spot: bool,
        spot_x: i16,
        spot_y: i16,
        for_notice: bool,
    ) -> CaretRect {
        if !has_spot && for_notice {
            return CaretRect::default();
        }
        if target_window == 0 {
            return CaretRect::default();
        }
        let base_x = ((target_window & 0xff) as i32) * 10;
        let base_y = 100;
        CaretRect {
            x: base_x + if has_spot { spot_x as i32 } else { 0 },
            y: base_y + if has_spot { spot_y as i32 } else { 0 },
            w: 0,
            h: 0,
            valid: true,
        }
    }

    fn translate_keycode(&self, keycode: u8, state: u16) -> u32 {
        let st = self.st.borrow();
        let Some(&mut_sym) = st.keymap.get(&keycode) else {
            return 0;
        };
        let mut sym = mut_sym;
        if (state & 0x0001) != 0 && sym >= b'a' as u32 && sym <= b'z' as u32 {
            sym = sym - b'a' as u32 + b'A' as u32;
        }
        sym
    }

    fn on_popup_update(&self, update: &PanelUpdate, caret: CaretRect) {
        let hook = {
            let mut st = self.st.borrow_mut();
            st.popup_updates.push((update.clone(), caret));
            st.on_popup_update_hook.clone()
        };
        if let Some(cb) = hook {
            cb();
        }
    }

    fn on_popup_reposition(&self, caret: CaretRect) {
        self.st.borrow_mut().repositions.push(caret);
    }

    fn on_popup_hide(&self) {
        self.st.borrow_mut().popup_hides += 1;
    }

    fn on_popup_hide_notice(&self) {
        self.st.borrow_mut().popup_hide_notices += 1;
    }
}

fn make_connect(order: xim::ByteOrder) -> Vec<u8> {
    let mut w = xim::WireWriter::new(order);
    w.write_u8(order as u8);
    w.write_u8(0);
    w.write_u16(1);
    w.write_u16(0);
    w.write_u16(0);
    w.finish_packet(xim::OP_CONNECT, 0)
}

fn make_open(order: xim::ByteOrder, locale: &str) -> Vec<u8> {
    let mut w = xim::WireWriter::new(order);
    w.write_u8(locale.len() as u8);
    w.write_string(locale);
    w.pad_to_4();
    w.finish_packet(xim::OP_OPEN, 0)
}

fn make_encoding_neg(order: xim::ByteOrder, imid: u16, encodings: &[&str]) -> Vec<u8> {
    let mut names = xim::WireWriter::new(order);
    for e in encodings {
        names.write_u8(e.len() as u8);
        names.write_string(e);
    }
    let mut w = xim::WireWriter::new(order);
    w.write_u16(imid);
    w.write_u16(names.size() as u16);
    w.write_bytes(names.bytes());
    w.pad_to_4();
    w.write_u16(0);
    w.write_u16(0);
    w.finish_packet(xim::OP_ENCODING_NEGOTIATION, 0)
}

fn make_get_im_values(order: xim::ByteOrder, imid: u16, ids: &[u16]) -> Vec<u8> {
    let mut w = xim::WireWriter::new(order);
    w.write_u16(imid);
    w.write_u16((ids.len() * 2) as u16);
    for &id in ids {
        w.write_u16(id);
    }
    w.pad_to_4();
    w.finish_packet(xim::OP_GET_IM_VALUES, 0)
}

fn write_test_attr(w: &mut xim::WireWriter, id: u16, val: &[u8]) {
    w.write_u16(id);
    w.write_u16(val.len() as u16);
    w.write_bytes(val);
    w.pad_to_4();
}

fn make_create_ic(
    order: xim::ByteOrder,
    imid: u16,
    client_win: u32,
    focus_win: u32,
    with_spot: bool,
    spot_x: i16,
    spot_y: i16,
) -> Vec<u8> {
    let mut attrs = xim::WireWriter::new(order);
    {
        let mut v = xim::WireWriter::new(order);
        v.write_u32(xim::STYLE_PREEDIT_POSITION | xim::STYLE_STATUS_NOTHING);
        write_test_attr(&mut attrs, xim::IC_ATTR_INPUT_STYLE, v.bytes());
    }
    if client_win != 0 {
        let mut v = xim::WireWriter::new(order);
        v.write_u32(client_win);
        write_test_attr(&mut attrs, xim::IC_ATTR_CLIENT_WINDOW, v.bytes());
    }
    if focus_win != 0 {
        let mut v = xim::WireWriter::new(order);
        v.write_u32(focus_win);
        write_test_attr(&mut attrs, xim::IC_ATTR_FOCUS_WINDOW, v.bytes());
    }
    if with_spot {
        let mut nested = xim::WireWriter::new(order);
        let mut sp = xim::WireWriter::new(order);
        sp.write_i16(spot_x);
        sp.write_i16(spot_y);
        write_test_attr(&mut nested, xim::IC_ATTR_SPOT_LOCATION, sp.bytes());
        write_test_attr(&mut attrs, xim::IC_ATTR_PREEDIT_ATTRIBUTES, nested.bytes());
    }
    let mut w = xim::WireWriter::new(order);
    w.write_u16(imid);
    w.write_u16(attrs.size() as u16);
    w.write_bytes(attrs.bytes());
    w.finish_packet(xim::OP_CREATE_IC, 0)
}

fn make_set_spot(order: xim::ByteOrder, imid: u16, icid: u16, spot_x: i16, spot_y: i16) -> Vec<u8> {
    let mut nested = xim::WireWriter::new(order);
    let mut sp = xim::WireWriter::new(order);
    sp.write_i16(spot_x);
    sp.write_i16(spot_y);
    write_test_attr(&mut nested, xim::IC_ATTR_SPOT_LOCATION, sp.bytes());

    let mut attrs = xim::WireWriter::new(order);
    write_test_attr(&mut attrs, xim::IC_ATTR_PREEDIT_ATTRIBUTES, nested.bytes());

    let mut w = xim::WireWriter::new(order);
    w.write_u16(imid);
    w.write_u16(icid);
    w.write_u16(attrs.size() as u16);
    w.write_u16(0);
    w.write_bytes(attrs.bytes());
    w.finish_packet(xim::OP_SET_IC_VALUES, 0)
}

#[allow(clippy::too_many_arguments)]
fn make_forward_key(
    order: xim::ByteOrder,
    imid: u16,
    icid: u16,
    keycode: u8,
    state: u16,
    release: bool,
    flag: u16,
    serial: u16,
) -> Vec<u8> {
    let ev = xim::X11KeyEventData {
        response_type: if release {
            xim::X11_KEY_RELEASE
        } else {
            xim::X11_KEY_PRESS
        },
        detail: keycode,
        sequence: serial,
        state,
        ..xim::X11KeyEventData::default()
    };
    let wire_ev = xim::serialize_x11_key_event(&ev, order);

    let mut w = xim::WireWriter::new(order);
    w.write_u16(imid);
    w.write_u16(icid);
    w.write_u16(flag);
    w.write_u16(serial);
    w.write_bytes(&wire_ev);
    w.finish_packet(xim::OP_FORWARD_EVENT, 0)
}

fn make_simple_ic_packet(order: xim::ByteOrder, op: u8, imid: u16, icid: u16) -> Vec<u8> {
    let mut w = xim::WireWriter::new(order);
    w.write_u16(imid);
    w.write_u16(icid);
    w.finish_packet(op, 0)
}

#[test]
fn little_and_big_endian_round_trip() {
    for order in [xim::ByteOrder::Little, xim::ByteOrder::Big] {
        let mut w = xim::WireWriter::new(order);
        w.write_u8(0xab);
        w.write_u8(0xcd);
        w.write_u16(0x1234);
        w.write_i16(-42);
        w.write_u32(0xdeadbeef);
        w.write_u8(5);
        w.write_string("hello");
        let pkt = w.finish_packet(xim::OP_OPEN_REPLY, 0);

        assert_eq!(pkt.len() % 4, 0);
        assert!(pkt.len() >= 4);
        assert_eq!(pkt[0], xim::OP_OPEN_REPLY);
        assert_eq!(pkt[1], 0);

        let mut r = xim::WireReader::new(&pkt[4..], order);
        assert_eq!(r.read_u8(), Some(0xab));
        assert_eq!(r.read_u8(), Some(0xcd));
        assert_eq!(r.read_u16(), Some(0x1234));
        assert_eq!(r.read_i16(), Some(-42));
        assert_eq!(r.read_u32(), Some(0xdeadbeef));
        assert_eq!(r.read_str8().as_deref(), Some("hello"));
    }

    let ev = xim::X11KeyEventData {
        response_type: xim::X11_KEY_PRESS,
        detail: 38,
        sequence: 0x1234,
        time: 0x01020304,
        root: 0x00000100,
        event: 0x00400001,
        root_x: -120,
        root_y: 480,
        event_x: 12,
        event_y: 34,
        state: 0x0141,
        same_screen: 1,
        ..xim::X11KeyEventData::default()
    };

    for order in [xim::ByteOrder::Little, xim::ByteOrder::Big] {
        let bytes = xim::serialize_x11_key_event(&ev, order);
        let decoded = xim::parse_x11_key_event(&bytes, order).expect("decode key event");
        assert_eq!(decoded, ev);
    }
}

#[test]
fn compound_text_utf8_encoding() {
    assert_eq!(xim::encode_compound_text_utf8(""), "");
    assert_eq!(
        xim::encode_compound_text_utf8("hello world\t\n"),
        "hello world\t\n"
    );
    assert_eq!(xim::encode_compound_text_utf8("你好"), "\x1b%G你好\x1b%@");
    assert_eq!(
        xim::encode_compound_text_utf8("日本語"),
        "\x1b%G日本語\x1b%@"
    );
    assert_eq!(
        xim::encode_compound_text_utf8("hi世界"),
        "\x1b%Ghi世界\x1b%@"
    );
    assert_eq!(
        xim::encode_text("你好", xim::TextEncoding::Utf8String),
        "你好"
    );
    assert_eq!(
        xim::encode_text("你好", xim::TextEncoding::CompoundText),
        "\x1b%G你好\x1b%@"
    );
}

#[test]
fn encode_text_bounded_preserves_utf8_and_compound_text_escapes() {
    // 3-byte CJK chars ("你") and 4-byte emoji ("🚀") must never split mid-codepoint.
    assert_eq!(xim::truncate_utf8_bytes("你好🚀", 0), "");
    assert_eq!(xim::truncate_utf8_bytes("你好🚀", 2), "");
    assert_eq!(xim::truncate_utf8_bytes("你好🚀", 3), "你");
    assert_eq!(xim::truncate_utf8_bytes("你好🚀", 5), "你");
    assert_eq!(xim::truncate_utf8_bytes("你好🚀", 6), "你好");
    assert_eq!(xim::truncate_utf8_bytes("你好🚀", 9), "你好");
    assert_eq!(xim::truncate_utf8_bytes("你好🚀", 10), "你好🚀");

    // UTF8_STRING truncates on char boundary within max_bytes.
    let cjk_long = "你".repeat(25_000); // 75_000 bytes > 0xfff0 (65_520)
    let utf8_enc = xim::encode_text_bounded(&cjk_long, xim::TextEncoding::Utf8String, 0xfff0);
    assert!(utf8_enc.len() <= 0xfff0);
    assert_eq!(utf8_enc.len(), 65_520);
    assert!(utf8_enc.chars().all(|c| c == '你'));

    // CompoundText reserves 6 bytes for \x1b%G and \x1b%@ so closing escape is intact.
    let ct_enc = xim::encode_text_bounded(&cjk_long, xim::TextEncoding::CompoundText, 0xfff0);
    assert!(ct_enc.len() <= 0xfff0);
    assert!(ct_enc.starts_with("\x1b%G"));
    assert!(ct_enc.ends_with("\x1b%@"));
    let inner = &ct_enc[3..ct_enc.len() - 3];
    assert!(inner.chars().all(|c| c == '你'));
    assert_eq!(inner.len(), 65_514); // 0xfff0 - 6 = 65_514, divisible by 3

    // Non-multiple-of-char-width budget still preserves valid UTF-8 and closing escape.
    let ct_small = xim::encode_text_bounded("你好🚀", xim::TextEncoding::CompoundText, 14);
    // Budget for UTF-8 payload is 14 - 6 = 8 bytes -> fits "你好" (6 bytes), not "🚀".
    assert_eq!(ct_small, "\x1b%G你好\x1b%@");
    assert!(ct_small.len() <= 14);

    // Printable-ASCII fast path under CompoundText keeps full max_bytes without reserving 6 bytes.
    let ascii_long = "a".repeat(0xfff0 + 100);
    let ct_ascii = xim::encode_text_bounded(&ascii_long, xim::TextEncoding::CompoundText, 0xfff0);
    assert_eq!(ct_ascii.len(), 0xfff0);
    assert!(ct_ascii.bytes().all(|b| b == b'a'));

    // Budget smaller than escape wrapper overhead returns empty for non-ASCII, keeps ASCII.
    assert_eq!(
        xim::encode_text_bounded("你好", xim::TextEncoding::CompoundText, 5),
        ""
    );
    assert_eq!(
        xim::encode_text_bounded("abcdef", xim::TextEncoding::CompoundText, 5),
        "abcde"
    );
}

#[test]
fn wm_class_and_xkb_rules_and_locales_and_button_mask() {
    assert_eq!(xim::parse_wm_class("navigator\0Firefox\0"), "Firefox");
    assert_eq!(xim::parse_wm_class("\0Steam\0"), "Steam");
    assert_eq!(xim::parse_wm_class("xterm"), "xterm");
    assert_eq!(xim::parse_wm_class(""), "");

    let rules = xim::parse_xkb_rules_names("evdev\0pc105\0us\0intl\0ctrl:nocaps\0");
    assert_eq!(rules.rules, "evdev");
    assert_eq!(rules.model, "pc105");
    assert_eq!(rules.layout, "us");
    assert_eq!(rules.variant, "intl");
    assert_eq!(rules.options, "ctrl:nocaps");

    let locs = xim::build_locales_reply("el_GR.UTF-8");
    assert!(locs.starts_with("@locale="));
    for expected in [
        "C", "POSIX", "en", "en_US", "zh", "zh_CN", "zh_TW", "ja", "ja_JP", "ko_KR", "fr_FR",
        "de_DE", "es_ES", "pt_BR", "ru_RU", "uk_UA", "cs_CZ", "el_GR", "el",
    ] {
        assert!(locs.contains(expected), "missing locale {expected}");
    }

    const KP_END: u32 = 0xff9c;
    let table: [u32; 8] = [
        b'a' as u32,
        b'A' as u32,
        b'q' as u32,
        b'Q' as u32,
        KP_END,
        keysym::KP_1,
        0,
        0,
    ];
    assert_eq!(
        xim::lookup_core_keysym(&table, 10, 11, 4, 10, 0x0000),
        b'a' as u32
    );
    assert_eq!(
        xim::lookup_core_keysym(&table, 10, 11, 4, 10, 0x0001),
        b'A' as u32
    );
    assert_eq!(
        xim::lookup_core_keysym(&table, 10, 11, 4, 10, 0x0002),
        b'A' as u32
    );
    assert_eq!(
        xim::lookup_core_keysym(&table, 10, 11, 4, 10, 1u16 << 13),
        b'q' as u32
    );
    assert_eq!(
        xim::lookup_core_keysym(&table, 10, 11, 4, 10, (1u16 << 13) | 0x0001),
        b'Q' as u32
    );
    assert_eq!(
        xim::lookup_core_keysym(&table, 10, 11, 4, 11, 0x0000),
        KP_END
    );
    assert_eq!(
        xim::lookup_core_keysym(&table, 10, 11, 4, 11, 0x0010),
        keysym::KP_1
    );
    assert_eq!(
        xim::lookup_core_keysym(&table, 10, 11, 4, 11, 0x0011),
        KP_END
    );
    assert_eq!(xim::lookup_core_keysym(&table, 10, 11, 4, 99, 0x0000), 0);

    assert_eq!(xim::key_mods_from_x11_state(0x0001), modifier::SHIFT);
    assert_eq!(xim::key_mods_from_x11_state(0x0002), modifier::LOCK);
    assert_eq!(xim::key_mods_from_x11_state(0x0004), modifier::CTRL);
    assert_eq!(xim::key_mods_from_x11_state(0x0008), modifier::ALT);
    assert_eq!(xim::key_mods_from_x11_state(0x0040), modifier::SUPER);
    for btn in [0x0100u16, 0x0200, 0x0400, 0x0800, 0x1000] {
        assert_eq!(xim::key_mods_from_x11_state(btn), modifier::NO_TAP);
    }
    assert_eq!(
        xim::key_mods_from_x11_state(0x0101),
        modifier::SHIFT | modifier::NO_TAP
    );
}

#[test]
fn full_handshake_and_typing_both_endiannesses() {
    for order in [xim::ByteOrder::Little, xim::ByteOrder::Big] {
        let tmp = ScopedTempDir::new();
        let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
        let sink = MockXimSink::new();
        sink.seed_default_keymap();
        sink.st
            .borrow_mut()
            .app_by_window
            .insert(0x1001, "TestApp".to_string());

        let proto = XimProtocol::new(
            app.clone(),
            Rc::downgrade(&(sink.clone() as Rc<dyn XimTransportSink>)),
        );
        let cid = 1;
        proto.add_client(cid);

        // 1. XIM_CONNECT
        proto.handle_packet(cid, &make_connect(order));
        {
            let st = sink.st.borrow();
            assert_eq!(st.sent.len(), 1);
            assert_eq!(st.sent.last().unwrap().opcode(), xim::OP_CONNECT_REPLY);
            let mut r = st.sent.last().unwrap().payload(order);
            assert_eq!(r.read_u16(), Some(1));
            assert_eq!(r.read_u16(), Some(0));
        }

        // 2. XIM_OPEN
        sink.st.borrow_mut().sent.clear();
        proto.handle_packet(cid, &make_open(order, "en_US.UTF-8"));
        let imid = {
            let st = sink.st.borrow();
            assert_eq!(st.sent.len(), 1);
            assert_eq!(st.sent.last().unwrap().opcode(), xim::OP_OPEN_REPLY);
            let mut r = st.sent.last().unwrap().payload(order);
            let imid = r.read_u16().unwrap();
            let im_len = r.read_u16().unwrap();
            assert_ne!(imid, 0);
            assert!(im_len > 0);
            assert!(r.skip(im_len as usize));
            let ic_len = r.read_u16().unwrap();
            let _unused = r.read_u16().unwrap();
            assert!(ic_len > 0);
            imid
        };

        // 3. XIM_QUERY_EXTENSION
        sink.st.borrow_mut().sent.clear();
        {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(0);
            proto.handle_packet(cid, &w.finish_packet(xim::OP_QUERY_EXTENSION, 0));
        }
        assert_eq!(sink.st.borrow().sent.len(), 1);
        assert_eq!(
            sink.st.borrow().sent[0].opcode(),
            xim::OP_QUERY_EXTENSION_REPLY
        );

        // 4. XIM_ENCODING_NEGOTIATION -> selects COMPOUND_TEXT when only COMPOUND_TEXT is offered
        sink.st.borrow_mut().sent.clear();
        proto.handle_packet(cid, &make_encoding_neg(order, imid, &["COMPOUND_TEXT"]));
        {
            let st = sink.st.borrow();
            assert_eq!(st.sent.len(), 1);
            assert_eq!(st.sent[0].opcode(), xim::OP_ENCODING_NEGOTIATION_REPLY);
            let mut r = st.sent[0].payload(order);
            assert_eq!(r.read_u16(), Some(imid));
            assert_eq!(r.read_u16(), Some(0));
            assert_eq!(r.read_i16(), Some(0));
        }

        // 5. XIM_GET_IM_VALUES -> XNQueryInputStyle
        sink.st.borrow_mut().sent.clear();
        proto.handle_packet(
            cid,
            &make_get_im_values(order, imid, &[xim::IM_ATTR_QUERY_INPUT_STYLE]),
        );
        {
            let st = sink.st.borrow();
            assert_eq!(st.sent.len(), 1);
            assert_eq!(st.sent[0].opcode(), xim::OP_GET_IM_VALUES_REPLY);
            let mut r = st.sent[0].payload(order);
            let _r_im = r.read_u16().unwrap();
            let _attrs_len = r.read_u16().unwrap();
            let attr_id = r.read_u16().unwrap();
            let val_len = r.read_u16().unwrap();
            assert_eq!(attr_id, xim::IM_ATTR_QUERY_INPUT_STYLE);
            let styles_count = r.read_u16().unwrap();
            let _unused = r.read_u16().unwrap();
            assert!(styles_count >= 3);
            assert_eq!(val_len, 4 + styles_count * 4);
            let first_style = r.read_u32().unwrap();
            assert_eq!(
                first_style,
                xim::STYLE_PREEDIT_POSITION | xim::STYLE_STATUS_NOTHING
            );
        }

        // 6. XIM_CREATE_IC -> XIM_CREATE_IC_REPLY + XIM_SET_EVENT_MASK
        sink.st.borrow_mut().sent.clear();
        proto.handle_packet(
            cid,
            &make_create_ic(order, imid, 0x1001, 0x1001, true, 40, 80),
        );
        let icid = {
            let st = sink.st.borrow();
            assert_eq!(st.sent.len(), 2);
            assert_eq!(st.sent[0].opcode(), xim::OP_CREATE_IC_REPLY);
            assert_eq!(st.sent[1].opcode(), xim::OP_SET_EVENT_MASK);
            let mut r0 = st.sent[0].payload(order);
            assert_eq!(r0.read_u16(), Some(imid));
            let icid = r0.read_u16().unwrap();
            assert_ne!(icid, 0);
            let mut r1 = st.sent[1].payload(order);
            let _r_im = r1.read_u16().unwrap();
            let _r_ic = r1.read_u16().unwrap();
            let fwd = r1.read_u32().unwrap();
            let sync = r1.read_u32().unwrap();
            assert_eq!(fwd, xim::X11_KEY_PRESS_MASK | xim::X11_KEY_RELEASE_MASK);
            assert_eq!(sync, xim::X11_KEY_PRESS_MASK | xim::X11_KEY_RELEASE_MASK);
            icid
        };

        // 7. XIM_GET_IC_VALUES -> XNFilterEvents + nested XNSpotLocation
        sink.st.borrow_mut().sent.clear();
        {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            w.write_u16(8);
            w.write_u16(xim::IC_ATTR_FILTER_EVENTS);
            w.write_u16(xim::IC_ATTR_PREEDIT_ATTRIBUTES);
            w.write_u16(xim::IC_ATTR_SPOT_LOCATION);
            w.write_u16(xim::IC_ATTR_SEPARATOR_OF_NESTED_LIST);
            proto.handle_packet(cid, &w.finish_packet(xim::OP_GET_IC_VALUES, 0));
        }
        {
            let st = sink.st.borrow();
            assert_eq!(st.sent.len(), 1);
            assert_eq!(st.sent[0].opcode(), xim::OP_GET_IC_VALUES_REPLY);
            let mut r = st.sent[0].payload(order);
            let _ = (r.read_u16(), r.read_u16(), r.read_u16(), r.read_u16());
            assert_eq!(r.read_u16(), Some(xim::IC_ATTR_FILTER_EVENTS));
            let _ = r.read_u16();
            assert_eq!(
                r.read_u32(),
                Some(xim::X11_KEY_PRESS_MASK | xim::X11_KEY_RELEASE_MASK)
            );
        }

        // 8. Focus IC and verify WM_CLASS app focus + XNSpotLocation reposition
        proto.handle_packet(
            cid,
            &make_simple_ic_packet(order, xim::OP_SET_IC_FOCUS, imid, icid),
        );
        assert_eq!(app.active_app_id(), "TestApp");

        sink.st.borrow_mut().repositions.clear();
        sink.st.borrow_mut().sent.clear();
        proto.handle_packet(cid, &make_set_spot(order, imid, icid, 123, 245));
        {
            let st = sink.st.borrow();
            assert_eq!(st.sent.len(), 1);
            assert_eq!(st.sent[0].opcode(), xim::OP_SET_IC_VALUES_REPLY);
            assert_eq!(st.repositions.len(), 1);
            assert!(st.repositions[0].valid);
            assert_eq!(st.repositions[0].x, 10 + 123);
            assert_eq!(st.repositions[0].y, 100 + 245);
        }

        // 9. Switch to Chinese and type "nihao " -> verify XIM_COMMIT (COMPOUND_TEXT) + XIM_SYNC_REPLY
        app.select_language(Lang::Chinese);
        let mut committed = String::new();
        for c in "nihao ".chars() {
            let kc = MockXimSink::code_for_char(c);
            sink.st.borrow_mut().sent.clear();
            proto.handle_packet(
                cid,
                &make_forward_key(
                    order,
                    imid,
                    icid,
                    kc,
                    0,
                    false,
                    xim::FORWARD_FLAG_SYNCHRONOUS,
                    1,
                ),
            );
            {
                let st = sink.st.borrow();
                assert!(!st.sent.is_empty());
                assert_eq!(st.sent.last().unwrap().opcode(), xim::OP_SYNC_REPLY);
                for p in &st.sent {
                    assert_ne!(
                        p.opcode(),
                        xim::OP_FORWARD_EVENT,
                        "Consumed Pinyin key must not be forwarded back"
                    );
                    if p.opcode() == xim::OP_COMMIT {
                        let mut r = p.payload(order);
                        let _c_im = r.read_u16().unwrap();
                        let _c_ic = r.read_u16().unwrap();
                        let flag = r.read_u16().unwrap();
                        let len = r.read_u16().unwrap();
                        assert_eq!(flag, xim::COMMIT_FLAG_LOOKUP_CHARS);
                        let bytes = r.read_bytes(len as usize).unwrap();
                        committed = String::from_utf8(bytes.to_vec()).unwrap();
                    }
                }
            }
            // Key release for swallowed key must also be swallowed with XIM_SYNC_REPLY.
            sink.st.borrow_mut().sent.clear();
            proto.handle_packet(
                cid,
                &make_forward_key(
                    order,
                    imid,
                    icid,
                    kc,
                    0,
                    true,
                    xim::FORWARD_FLAG_SYNCHRONOUS,
                    1,
                ),
            );
            let st = sink.st.borrow();
            assert_eq!(st.sent.len(), 1);
            assert_eq!(st.sent[0].opcode(), xim::OP_SYNC_REPLY);
        }
        assert_eq!(committed, xim::encode_compound_text_utf8("你好"));

        // 10. Clean teardown: DESTROY_IC, CLOSE, DISCONNECT
        sink.st.borrow_mut().sent.clear();
        proto.handle_packet(
            cid,
            &make_simple_ic_packet(order, xim::OP_DESTROY_IC, imid, icid),
        );
        assert_eq!(sink.st.borrow().sent.len(), 1);
        assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_DESTROY_IC_REPLY);
        assert_eq!(proto.ic_count(), 0);

        sink.st.borrow_mut().sent.clear();
        proto.handle_packet(cid, &make_simple_ic_packet(order, xim::OP_CLOSE, imid, 0));
        assert_eq!(sink.st.borrow().sent.len(), 1);
        assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_CLOSE_REPLY);
        assert_eq!(proto.im_count(), 0);

        sink.st.borrow_mut().sent.clear();
        let w = xim::WireWriter::new(order);
        proto.handle_packet(cid, &w.finish_packet(xim::OP_DISCONNECT, 0));
        assert_eq!(sink.st.borrow().sent.len(), 1);
        assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_DISCONNECT_REPLY);
        assert_eq!(sink.st.borrow().closed_clients, vec![cid]);
        assert_eq!(proto.client_count(), 0);
    }
}

#[test]
fn sync_reply_raii_guard_invariant_every_branch() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockXimSink::new();
    sink.seed_default_keymap();
    let proto = XimProtocol::new(
        app.clone(),
        Rc::downgrade(&(sink.clone() as Rc<dyn XimTransportSink>)),
    );

    let order = xim::ByteOrder::Little;
    let cid = 7;
    proto.add_client(cid);
    proto.handle_packet(cid, &make_connect(order));
    proto.handle_packet(cid, &make_open(order, "en_US"));
    let imid = 1;
    proto.handle_packet(
        cid,
        &make_create_ic(order, imid, 0x2001, 0x2001, true, 10, 20),
    );
    let icid = 1;

    // Branch 1: Unconsumed key in English -> XIM_FORWARD_EVENT(flag=0) + XIM_SYNC_REPLY.
    sink.st.borrow_mut().sent.clear();
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            imid,
            icid,
            MockXimSink::code_for_char('a'),
            0,
            false,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );
    {
        let st = sink.st.borrow();
        assert_eq!(st.sent.len(), 2);
        assert_eq!(st.sent[0].opcode(), xim::OP_FORWARD_EVENT);
        assert_eq!(st.sent[1].opcode(), xim::OP_SYNC_REPLY);
        let mut r = st.sent[0].payload(order);
        let _ = (r.read_u16(), r.read_u16());
        assert_eq!(r.read_u16(), Some(0));
    }

    // Branch 2: Swallowed key in Chinese -> XIM_SYNC_REPLY only.
    app.select_language(Lang::Chinese);
    sink.st.borrow_mut().sent.clear();
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            imid,
            icid,
            MockXimSink::code_for_char('n'),
            0,
            false,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );
    assert_eq!(sink.st.borrow().sent.len(), 1);
    assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_SYNC_REPLY);

    // Branch 3: Non-key X11 event (MotionNotify = 6) -> forwarded back + XIM_SYNC_REPLY.
    sink.st.borrow_mut().sent.clear();
    {
        let motion = xim::X11KeyEventData {
            response_type: 6,
            ..xim::X11KeyEventData::default()
        };
        let wire = xim::serialize_x11_key_event(&motion, order);
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u16(xim::FORWARD_FLAG_SYNCHRONOUS);
        w.write_u16(9);
        w.write_bytes(&wire);
        proto.handle_packet(cid, &w.finish_packet(xim::OP_FORWARD_EVENT, 0));
    }
    assert_eq!(sink.st.borrow().sent.len(), 2);
    assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_FORWARD_EVENT);
    assert_eq!(sink.st.borrow().sent[1].opcode(), xim::OP_SYNC_REPLY);

    // Branch 4: Unknown / destroyed IC -> XIM_ERROR + XIM_SYNC_REPLY.
    sink.st.borrow_mut().sent.clear();
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            imid,
            999,
            MockXimSink::code_for_char('a'),
            0,
            false,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );
    assert_eq!(sink.st.borrow().sent.len(), 2);
    assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_ERROR);
    assert_eq!(sink.st.borrow().sent[1].opcode(), xim::OP_SYNC_REPLY);

    // Branch 5: Truncated XIM_FORWARD_EVENT (missing xEvent) -> XIM_ERROR + XIM_SYNC_REPLY.
    sink.st.borrow_mut().sent.clear();
    {
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u16(xim::FORWARD_FLAG_SYNCHRONOUS);
        w.write_u16(12);
        proto.handle_packet(cid, &w.finish_packet(xim::OP_FORWARD_EVENT, 0));
    }
    assert_eq!(sink.st.borrow().sent.len(), 2);
    assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_ERROR);
    assert_eq!(sink.st.borrow().sent[1].opcode(), xim::OP_SYNC_REPLY);

    // Branch 5b: Wire-level truncated XIM_FORWARD_EVENT -> XIM_ERROR + XIM_SYNC_REPLY.
    sink.st.borrow_mut().sent.clear();
    let trunc_pkt = [
        xim::OP_FORWARD_EVENT,
        0,
        10,
        0,
        imid as u8,
        0,
        icid as u8,
        0,
        xim::FORWARD_FLAG_SYNCHRONOUS as u8,
        0,
    ];
    proto.handle_packet(cid, &trunc_pkt);
    assert_eq!(sink.st.borrow().sent.len(), 2);
    assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_ERROR);
    assert_eq!(sink.st.borrow().sent[1].opcode(), xim::OP_SYNC_REPLY);

    // Branch 6: IC destroyed re-entrantly MID-EVENT -> STILL guarantees XIM_SYNC_REPLY!
    sink.st.borrow_mut().sent.clear();
    let destroyed_mid_event = Rc::new(RefCell::new(false));
    {
        let flag = destroyed_mid_event.clone();
        let proto_weak = Rc::downgrade(&proto);
        sink.st.borrow_mut().on_popup_update_hook = Some(Rc::new(move || {
            if !*flag.borrow() {
                *flag.borrow_mut() = true;
                if let Some(p) = proto_weak.upgrade() {
                    p.handle_packet(
                        cid,
                        &make_simple_ic_packet(order, xim::OP_DESTROY_IC, imid, icid),
                    );
                }
            }
        }));
    }
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            imid,
            icid,
            MockXimSink::code_for_char('i'),
            0,
            false,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );
    sink.st.borrow_mut().on_popup_update_hook = None;
    assert!(*destroyed_mid_event.borrow());
    assert_eq!(proto.ic_count(), 0);
    assert!(!sink.st.borrow().sent.is_empty());
    assert_eq!(
        sink.st.borrow().sent.last().unwrap().opcode(),
        xim::OP_SYNC_REPLY
    );

    // Branch 7: Asynchronous XIM_FORWARD_EVENT (flag = 0) -> no spurious XIM_SYNC_REPLY.
    proto.handle_packet(
        cid,
        &make_create_ic(order, imid, 0x2002, 0x2002, false, 0, 0),
    );
    let icid2 = 2;
    app.select_language(Lang::English);
    sink.st.borrow_mut().sent.clear();
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            imid,
            icid2,
            MockXimSink::code_for_char('x'),
            0,
            false,
            0,
            1,
        ),
    );
    assert_eq!(sink.st.borrow().sent.len(), 1);
    assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_FORWARD_EVENT);
}

#[test]
fn shift_tap_balanced_forward_and_button_mask_disarms_tap() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockXimSink::new();
    sink.seed_default_keymap();
    let proto = XimProtocol::new(
        app.clone(),
        Rc::downgrade(&(sink.clone() as Rc<dyn XimTransportSink>)),
    );

    let order = xim::ByteOrder::Little;
    let cid = 1;
    proto.add_client(cid);
    proto.handle_packet(cid, &make_connect(order));
    proto.handle_packet(cid, &make_open(order, "en_US"));
    proto.handle_packet(cid, &make_create_ic(order, 1, 0x3001, 0x3001, true, 10, 10));
    proto.handle_packet(
        cid,
        &make_simple_ic_packet(order, xim::OP_SET_IC_FOCUS, 1, 1),
    );
    app.select_language(Lang::Chinese);
    assert!(!app.with_core_mut(|c| c.latin()));

    // Mouse button held + Shift tap (Button1Mask = 0x0100 -> mod::NoTap) must NOT toggle Latin mode.
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            1,
            1,
            50,
            0x0100,
            false,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            1,
            1,
            50,
            0x0101,
            true,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );
    assert!(!app.with_core_mut(|c| c.latin()));

    // Bare Shift tap (no mouse button): toggles Latin mode AND forwards BOTH press and release.
    sink.st.borrow_mut().sent.clear();
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            1,
            1,
            50,
            0x0000,
            false,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );
    assert_eq!(sink.st.borrow().sent.len(), 2);
    assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_FORWARD_EVENT);
    assert_eq!(sink.st.borrow().sent[1].opcode(), xim::OP_SYNC_REPLY);

    sink.st.borrow_mut().sent.clear();
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            1,
            1,
            50,
            0x0001,
            true,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );
    assert!(app.with_core_mut(|c| c.latin()));
    assert_eq!(sink.st.borrow().sent.len(), 2);
    assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_FORWARD_EVENT);
    assert_eq!(sink.st.borrow().sent[1].opcode(), xim::OP_SYNC_REPLY);
}

#[test]
fn reset_ic_and_per_app_language_memory_and_malformed_packets() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockXimSink::new();
    sink.seed_default_keymap();
    {
        let mut st = sink.st.borrow_mut();
        st.app_by_window.insert(0x4001, "ChatApp".to_string());
        st.app_by_window.insert(0x4002, "GameApp".to_string());
    }
    let proto = XimProtocol::new(
        app.clone(),
        Rc::downgrade(&(sink.clone() as Rc<dyn XimTransportSink>)),
    );

    let order = xim::ByteOrder::Little;
    let cid = 1;
    proto.add_client(cid);
    proto.handle_packet(cid, &make_connect(order));
    proto.handle_packet(cid, &make_open(order, "en_US"));

    // Prefer UTF8_STRING when offered alongside COMPOUND_TEXT.
    sink.st.borrow_mut().sent.clear();
    proto.handle_packet(
        cid,
        &make_encoding_neg(order, 1, &["COMPOUND_TEXT", "UTF8_STRING"]),
    );
    {
        let st = sink.st.borrow();
        assert_eq!(st.sent.len(), 1);
        let mut r = st.sent[0].payload(order);
        let _ = (r.read_u16(), r.read_u16());
        assert_eq!(r.read_i16(), Some(1));
    }

    proto.handle_packet(cid, &make_create_ic(order, 1, 0x4001, 0x4001, false, 0, 0)); // ic 1 = ChatApp
    proto.handle_packet(cid, &make_create_ic(order, 1, 0x4002, 0x4002, false, 0, 0)); // ic 2 = GameApp

    // ChatApp in Chinese, type "ni", then ResetIC commits "ni".
    proto.handle_packet(
        cid,
        &make_simple_ic_packet(order, xim::OP_SET_IC_FOCUS, 1, 1),
    );
    assert_eq!(app.active_app_id(), "ChatApp");
    app.select_language(Lang::Chinese);
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            1,
            1,
            MockXimSink::code_for_char('n'),
            0,
            false,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );
    proto.handle_packet(
        cid,
        &make_forward_key(
            order,
            1,
            1,
            MockXimSink::code_for_char('i'),
            0,
            false,
            xim::FORWARD_FLAG_SYNCHRONOUS,
            1,
        ),
    );

    sink.st.borrow_mut().sent.clear();
    proto.handle_packet(cid, &make_simple_ic_packet(order, xim::OP_RESET_IC, 1, 1));
    {
        let st = sink.st.borrow();
        assert_eq!(st.sent.len(), 1);
        assert_eq!(st.sent[0].opcode(), xim::OP_RESET_IC_REPLY);
        let mut r = st.sent[0].payload(order);
        let _ = (r.read_u16(), r.read_u16());
        let len = r.read_u16().unwrap();
        let bytes = r.read_bytes(len as usize).unwrap();
        assert_eq!(std::str::from_utf8(bytes).unwrap(), "ni");
    }

    // Switch focus to GameApp -> starts in home language (English). Switch back to ChatApp -> restores Chinese.
    proto.handle_packet(
        cid,
        &make_simple_ic_packet(order, xim::OP_SET_IC_FOCUS, 1, 2),
    );
    assert_eq!(app.active_app_id(), "GameApp");
    assert_eq!(app.with_core(|c| c.active_scope().to_string()), "GameApp");
    assert_eq!(app.with_core(|c| c.language()), Lang::English);

    proto.handle_packet(
        cid,
        &make_simple_ic_packet(order, xim::OP_SET_IC_FOCUS, 1, 1),
    );
    assert_eq!(app.active_app_id(), "ChatApp");
    assert_eq!(app.with_core(|c| c.active_scope().to_string()), "ChatApp");
    assert_eq!(app.with_core(|c| c.language()), Lang::Chinese);

    // Unnamed window: repeated XNSpotLocation updates must NOT trigger repeated resolveClientApp walks.
    proto.handle_packet(cid, &make_create_ic(order, 1, 0x9999, 0x9999, true, 10, 10)); // ic 3 = unnamed
    let calls_after_create = sink.st.borrow().resolve_client_app_calls;
    proto.handle_packet(
        cid,
        &make_simple_ic_packet(order, xim::OP_SET_IC_FOCUS, 1, 3),
    );
    assert!(app.with_core(|c| c.active_scope().is_empty()));
    let calls_after_first_focus = sink.st.borrow().resolve_client_app_calls;
    assert_eq!(calls_after_first_focus, calls_after_create + 1);
    for i in 0..5i16 {
        proto.handle_packet(cid, &make_set_spot(order, 1, 3, 20 + i * 5, 40));
    }
    assert_eq!(
        sink.st.borrow().resolve_client_app_calls,
        calls_after_first_focus
    );

    // Unfocus clears trusted scope.
    proto.handle_packet(
        cid,
        &make_simple_ic_packet(order, xim::OP_SET_IC_FOCUS, 1, 1),
    );
    assert_eq!(app.with_core(|c| c.active_scope().to_string()), "ChatApp");
    proto.handle_packet(
        cid,
        &make_simple_ic_packet(order, xim::OP_UNSET_IC_FOCUS, 1, 1),
    );
    assert!(app.with_core(|c| c.active_scope().is_empty()));

    // Malformed / truncated packets must never crash or read out of bounds.
    let garbage: Vec<Vec<u8>> = vec![
        vec![],
        vec![1],
        vec![1, 0, 1],
        vec![xim::OP_CONNECT, 0, 1, 0, b'X', 0, 0, 0],
        vec![xim::OP_OPEN, 0, 99, 0, 1, b'C', 0, 0],
        vec![xim::OP_OPEN, 0, 1, 0, 200, b'a', b'b', b'c'],
        vec![xim::OP_ENCODING_NEGOTIATION, 0, 1, 0, 1, 0, 200, 0],
        vec![xim::OP_CREATE_IC, 0, 1, 0, 1, 0, 100, 0],
        vec![xim::OP_SET_IC_VALUES, 0, 1, 0, 1, 0, 1, 0],
        vec![xim::OP_GET_IC_VALUES, 0, 1, 0, 1, 0, 1, 0],
        vec![xim::OP_FORWARD_EVENT, 0, 1, 0, 1, 0, 1, 0],
        vec![250, 0, 0, 0],
    ];
    for pkt in &garbage {
        proto.handle_packet(cid, pkt);
    }
    // Protocol remains alive and responsive to XIM_SYNC after malformed inputs.
    sink.st.borrow_mut().sent.clear();
    proto.handle_packet(cid, &make_simple_ic_packet(order, xim::OP_SYNC, 1, 1));
    assert_eq!(sink.st.borrow().sent.len(), 1);
    assert_eq!(sink.st.borrow().sent[0].opcode(), xim::OP_SYNC_REPLY);
}

fn make_set_ic_windows(
    order: xim::ByteOrder,
    imid: u16,
    icid: u16,
    client_win: u32,
    focus_win: u32,
) -> Vec<u8> {
    let mut attrs = xim::WireWriter::new(order);
    {
        let mut v = xim::WireWriter::new(order);
        v.write_u32(client_win);
        write_test_attr(&mut attrs, xim::IC_ATTR_CLIENT_WINDOW, v.bytes());
    }
    {
        let mut v = xim::WireWriter::new(order);
        v.write_u32(focus_win);
        write_test_attr(&mut attrs, xim::IC_ATTR_FOCUS_WINDOW, v.bytes());
    }
    let mut w = xim::WireWriter::new(order);
    w.write_u16(imid);
    w.write_u16(icid);
    w.write_u16(attrs.size() as u16);
    w.write_u16(0);
    w.write_bytes(attrs.bytes());
    w.finish_packet(xim::OP_SET_IC_VALUES, 0)
}

#[test]
fn set_ic_values_preserves_pending_turn_when_program_unchanged_and_clears_stale_program() {
    let tmp = ScopedTempDir::new();
    let app = SebTypeApp::new(ptr::null_mut(), test_app_opts(tmp.path()));
    let sink = MockXimSink::new();
    sink.seed_default_keymap();
    {
        let mut st = sink.st.borrow_mut();
        st.app_by_window.insert(0x5001, "ChatApp".to_string());
        st.app_by_window.insert(0x5002, "ChatApp".to_string());
    }
    let proto = XimProtocol::new(
        app.clone(),
        Rc::downgrade(&(sink.clone() as Rc<dyn XimTransportSink>)),
    );

    let order = xim::ByteOrder::Little;
    let cid = 1;
    proto.add_client(cid);
    proto.handle_packet(cid, &make_connect(order));
    proto.handle_packet(cid, &make_open(order, "en_US.UTF-8"));
    proto.handle_packet(cid, &make_encoding_neg(order, 1, &["UTF8_STRING"]));
    proto.handle_packet(cid, &make_create_ic(order, 1, 0x5001, 0x5001, false, 0, 0));
    proto.handle_packet(
        cid,
        &make_simple_ic_packet(order, xim::OP_SET_IC_FOCUS, 1, 1),
    );
    assert_eq!(app.active_app_id(), "ChatApp");
    assert_eq!(app.with_core(|c| c.active_scope()), "ChatApp");

    app.select_language(Lang::Chinese);
    let type_str = |s: &str| {
        for c in s.chars() {
            let kc = MockXimSink::code_for_char(c);
            proto.handle_packet(
                cid,
                &make_forward_key(order, 1, 1, kc, 0, false, xim::FORWARD_FLAG_SYNCHRONOUS, 1),
            );
            proto.handle_packet(
                cid,
                &make_forward_key(order, 1, 1, kc, 0, true, xim::FORWARD_FLAG_SYNCHRONOUS, 1),
            );
        }
    };

    // Commit first phrase into ChatApp's pending_turn.
    type_str("nihao ");
    assert!(app
        .with_core(|c| c.recent_context().recent_text("ChatApp", 1024))
        .is_empty());

    // Switch focus_window to another window belonging to the SAME "ChatApp":
    // must NOT spuriously call focus_app or flush pending_turn.
    proto.handle_packet(cid, &make_set_ic_windows(order, 1, 1, 0x5001, 0x5002));
    assert_eq!(app.active_app_id(), "ChatApp");
    assert_eq!(app.with_core(|c| c.active_scope()), "ChatApp");
    assert!(app
        .with_core(|c| c.recent_context().recent_text("ChatApp", 1024))
        .is_empty());

    // Commit a second phrase; it stays in the same unbroken pending_turn.
    type_str("shijie ");
    assert!(app
        .with_core(|c| c.recent_context().recent_text("ChatApp", 1024))
        .is_empty());

    // Switch both windows to an unresolved window (0x5999 -> ""):
    // must clear stale "ChatApp" program & scope and flush the combined turn cleanly.
    proto.handle_packet(cid, &make_set_ic_windows(order, 1, 1, 0x5999, 0x5999));
    assert_ne!(app.active_app_id(), "ChatApp");
    assert!(app.with_core(|c| c.active_scope()).is_empty());
    let flushed = app.with_core(|c| c.recent_context().recent_text("ChatApp", 1024));
    assert!(
        !flushed.is_empty() && !flushed.contains('\n'),
        "expected a single unbroken flushed turn for ChatApp, got {flushed:?}"
    );
}
