//! Portable XIM wire-format codec, protocol constants, compound-text encoding,
//! and X11 core keymap/event helpers.

use sebtype_core::modifier;

#[cfg(has_system_libs)]
use crate::ffi::xkb;

pub const OP_CONNECT: u8 = 1;
pub const OP_CONNECT_REPLY: u8 = 2;
pub const OP_DISCONNECT: u8 = 3;
pub const OP_DISCONNECT_REPLY: u8 = 4;
pub const OP_ERROR: u8 = 20;
pub const OP_OPEN: u8 = 30;
pub const OP_OPEN_REPLY: u8 = 31;
pub const OP_CLOSE: u8 = 32;
pub const OP_CLOSE_REPLY: u8 = 33;
pub const OP_TRIGGER_NOTIFY: u8 = 34;
pub const OP_TRIGGER_NOTIFY_REPLY: u8 = 35;
pub const OP_SET_EVENT_MASK: u8 = 37;
pub const OP_ENCODING_NEGOTIATION: u8 = 38;
pub const OP_ENCODING_NEGOTIATION_REPLY: u8 = 39;
pub const OP_QUERY_EXTENSION: u8 = 40;
pub const OP_QUERY_EXTENSION_REPLY: u8 = 41;
pub const OP_GET_IM_VALUES: u8 = 44;
pub const OP_GET_IM_VALUES_REPLY: u8 = 45;
pub const OP_CREATE_IC: u8 = 50;
pub const OP_CREATE_IC_REPLY: u8 = 51;
pub const OP_DESTROY_IC: u8 = 52;
pub const OP_DESTROY_IC_REPLY: u8 = 53;
pub const OP_SET_IC_VALUES: u8 = 54;
pub const OP_SET_IC_VALUES_REPLY: u8 = 55;
pub const OP_GET_IC_VALUES: u8 = 56;
pub const OP_GET_IC_VALUES_REPLY: u8 = 57;
pub const OP_SET_IC_FOCUS: u8 = 58;
pub const OP_UNSET_IC_FOCUS: u8 = 59;
pub const OP_FORWARD_EVENT: u8 = 60;
pub const OP_SYNC: u8 = 61;
pub const OP_SYNC_REPLY: u8 = 62;
pub const OP_COMMIT: u8 = 63;
pub const OP_RESET_IC: u8 = 64;
pub const OP_RESET_IC_REPLY: u8 = 65;

pub const FORWARD_FLAG_SYNCHRONOUS: u16 = 0x0001;
pub const FORWARD_FLAG_FILTER: u16 = 0x0002;
pub const FORWARD_FLAG_LOOKUP_STRING: u16 = 0x0004;

pub const COMMIT_FLAG_SYNCHRONOUS: u16 = 0x0001;
pub const COMMIT_FLAG_LOOKUP_CHARS: u16 = 0x0002;
pub const COMMIT_FLAG_LOOKUP_KEYSYM: u16 = 0x0004;

pub const ERROR_FLAG_IM_VALID: u16 = 0x0001;
pub const ERROR_FLAG_IC_VALID: u16 = 0x0002;
pub const ERROR_BAD_PROTOCOL: u16 = 13;
pub const ERROR_BAD_SOMETHING: u16 = 999;

pub const STYLE_PREEDIT_POSITION: u32 = 0x0004;
pub const STYLE_PREEDIT_NOTHING: u32 = 0x0008;
pub const STYLE_PREEDIT_NONE: u32 = 0x0010;
pub const STYLE_STATUS_NOTHING: u32 = 0x0400;
pub const STYLE_STATUS_NONE: u32 = 0x0800;

pub const X11_KEY_PRESS_MASK: u32 = 0x0001;
pub const X11_KEY_RELEASE_MASK: u32 = 0x0002;
pub const X11_KEY_PRESS: u8 = 2;
pub const X11_KEY_RELEASE: u8 = 3;

pub const TYPE_SEPARATOR_OF_NESTED_LIST: u16 = 0;
pub const TYPE_BYTE: u16 = 1;
pub const TYPE_WORD: u16 = 2;
pub const TYPE_LONG: u16 = 3;
pub const TYPE_CHAR: u16 = 4;
pub const TYPE_WINDOW: u16 = 5;
pub const TYPE_XIM_STYLES: u16 = 10;
pub const TYPE_X_RECTANGLE: u16 = 11;
pub const TYPE_X_POINT: u16 = 12;
pub const TYPE_X_FONT_SET: u16 = 13;
pub const TYPE_PREEDIT_STATE: u16 = 18;
pub const TYPE_RESET_STATE: u16 = 19;
pub const TYPE_NESTED_LIST: u16 = 0x7fff;

pub const IM_ATTR_QUERY_INPUT_STYLE: u16 = 1;

pub const IC_ATTR_INPUT_STYLE: u16 = 1;
pub const IC_ATTR_CLIENT_WINDOW: u16 = 2;
pub const IC_ATTR_FOCUS_WINDOW: u16 = 3;
pub const IC_ATTR_FILTER_EVENTS: u16 = 4;
pub const IC_ATTR_PREEDIT_ATTRIBUTES: u16 = 5;
pub const IC_ATTR_STATUS_ATTRIBUTES: u16 = 6;
pub const IC_ATTR_SPOT_LOCATION: u16 = 7;
pub const IC_ATTR_AREA: u16 = 8;
pub const IC_ATTR_AREA_NEEDED: u16 = 9;
pub const IC_ATTR_FONT_SET: u16 = 10;
pub const IC_ATTR_FOREGROUND: u16 = 11;
pub const IC_ATTR_BACKGROUND: u16 = 12;
pub const IC_ATTR_LINE_SPACE: u16 = 13;
pub const IC_ATTR_SEPARATOR_OF_NESTED_LIST: u16 = 14;
pub const IC_ATTR_PREEDIT_STATE: u16 = 15;
pub const IC_ATTR_RESET_STATE: u16 = 16;
pub const IC_ATTR_COLOR_MAP: u16 = 17;
pub const IC_ATTR_STD_COLOR_MAP: u16 = 18;
pub const IC_ATTR_BACKGROUND_PIXMAP: u16 = 19;
pub const IC_ATTR_CURSOR: u16 = 20;
pub const IC_ATTR_RESOURCE_NAME: u16 = 21;
pub const IC_ATTR_RESOURCE_CLASS: u16 = 22;

pub const PREEDIT_ENABLE: u32 = 1;
pub const RESET_INITIAL_STATE: u32 = 1;
pub const MAX_PACKET_BYTES: usize = 1024 * 1024;

const KEY_KP_HOME: u32 = 0xff95;
const KEY_KP_DELETE: u32 = 0xff9f;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[repr(u8)]
pub enum ByteOrder {
    Big = 0x42,    // 'B'
    Little = 0x6c, // 'l'
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum TextEncoding {
    CompoundText,
    Utf8String,
}

pub const fn pad4(n: usize) -> usize {
    (4 - (n % 4)) % 4
}

pub struct WireReader<'a> {
    data: &'a [u8],
    order: ByteOrder,
    pos: usize,
}

impl<'a> WireReader<'a> {
    pub fn new(data: &'a [u8], order: ByteOrder) -> Self {
        Self {
            data,
            order,
            pos: 0,
        }
    }
    pub fn pos(&self) -> usize {
        self.pos
    }
    pub fn size(&self) -> usize {
        self.data.len()
    }
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    pub fn order(&self) -> ByteOrder {
        self.order
    }
    pub fn skip(&mut self, n: usize) -> bool {
        if n > self.remaining() {
            return false;
        }
        self.pos += n;
        true
    }
    pub fn skip_pad4(&mut self) -> bool {
        self.skip(pad4(self.pos))
    }
    pub fn read_u8(&mut self) -> Option<u8> {
        if self.remaining() < 1 {
            return None;
        }
        let v = self.data[self.pos];
        self.pos += 1;
        Some(v)
    }
    pub fn read_u16(&mut self) -> Option<u16> {
        if self.remaining() < 2 {
            return None;
        }
        let b = [self.data[self.pos], self.data[self.pos + 1]];
        self.pos += 2;
        Some(match self.order {
            ByteOrder::Big => u16::from_be_bytes(b),
            ByteOrder::Little => u16::from_le_bytes(b),
        })
    }
    pub fn read_i16(&mut self) -> Option<i16> {
        self.read_u16().map(|u| u as i16)
    }
    pub fn read_u32(&mut self) -> Option<u32> {
        if self.remaining() < 4 {
            return None;
        }
        let b = [
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ];
        self.pos += 4;
        Some(match self.order {
            ByteOrder::Big => u32::from_be_bytes(b),
            ByteOrder::Little => u32::from_le_bytes(b),
        })
    }
    pub fn read_bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.remaining() {
            return None;
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Some(slice)
    }
    pub fn read_str8(&mut self) -> Option<String> {
        let len = self.read_u8()? as usize;
        let bytes = self.read_bytes(len)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
    pub fn read_str16(&mut self) -> Option<String> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_bytes(len)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

pub struct WireWriter {
    order: ByteOrder,
    buf: Vec<u8>,
}

impl WireWriter {
    pub fn new(order: ByteOrder) -> Self {
        Self {
            order,
            buf: Vec::new(),
        }
    }
    pub fn order(&self) -> ByteOrder {
        self.order
    }
    pub fn size(&self) -> usize {
        self.buf.len()
    }
    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }
    pub fn take_bytes(self) -> Vec<u8> {
        self.buf
    }
    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    pub fn write_u16(&mut self, v: u16) {
        let b = match self.order {
            ByteOrder::Big => v.to_be_bytes(),
            ByteOrder::Little => v.to_le_bytes(),
        };
        self.buf.extend_from_slice(&b);
    }
    pub fn write_i16(&mut self, v: i16) {
        self.write_u16(v as u16);
    }
    pub fn write_u32(&mut self, v: u32) {
        let b = match self.order {
            ByteOrder::Big => v.to_be_bytes(),
            ByteOrder::Little => v.to_le_bytes(),
        };
        self.buf.extend_from_slice(&b);
    }
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }
    pub fn write_string(&mut self, s: &str) {
        self.buf.extend_from_slice(s.as_bytes());
    }
    pub fn pad_to_4(&mut self) {
        let p = pad4(self.buf.len());
        self.buf.resize(self.buf.len() + p, 0);
    }
    pub fn finish_packet(mut self, major_opcode: u8, minor_opcode: u8) -> Vec<u8> {
        self.pad_to_4();
        let units = self.buf.len() / 4;
        if units > 0xffff {
            return Vec::new();
        }
        let len16 = units as u16;
        let len_bytes = match self.order {
            ByteOrder::Big => len16.to_be_bytes(),
            ByteOrder::Little => len16.to_le_bytes(),
        };
        let mut pkt = Vec::with_capacity(4 + self.buf.len());
        pkt.push(major_opcode);
        pkt.push(minor_opcode);
        pkt.extend_from_slice(&len_bytes);
        pkt.extend_from_slice(&self.buf);
        pkt
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct X11KeyEventData {
    pub response_type: u8,
    pub detail: u8,
    pub sequence: u16,
    pub time: u32,
    pub root: u32,
    pub event: u32,
    pub child: u32,
    pub root_x: i16,
    pub root_y: i16,
    pub event_x: i16,
    pub event_y: i16,
    pub state: u16,
    pub same_screen: u8,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct XkbRuleNamesData {
    pub rules: String,
    pub model: String,
    pub layout: String,
    pub variant: String,
    pub options: String,
}

fn is_compound_text_plain_ascii(s: &str) -> bool {
    s.bytes()
        .all(|c| (0x20..=0x7e).contains(&c) || c == b'\t' || c == b'\n')
}

pub fn encode_compound_text_utf8(utf8: &str) -> String {
    if utf8.is_empty() {
        return String::new();
    }
    if is_compound_text_plain_ascii(utf8) {
        return utf8.to_string();
    }
    let mut out = String::with_capacity(utf8.len() + 6);
    out.push_str("\x1b%G");
    out.push_str(utf8);
    out.push_str("\x1b%@");
    out
}

pub fn encode_text(utf8: &str, encoding: TextEncoding) -> String {
    match encoding {
        TextEncoding::Utf8String => utf8.to_string(),
        TextEncoding::CompoundText => encode_compound_text_utf8(utf8),
    }
}

pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn encode_text_bounded(utf8: &str, encoding: TextEncoding, max_bytes: usize) -> String {
    match encoding {
        TextEncoding::Utf8String => truncate_utf8_bytes(utf8, max_bytes).to_string(),
        TextEncoding::CompoundText => {
            let full_candidate = truncate_utf8_bytes(utf8, max_bytes);
            if is_compound_text_plain_ascii(full_candidate) {
                return full_candidate.to_string();
            }
            // Reserve 6 bytes for CompoundText UTF-8 escape wrappers (`\x1b%G` and `\x1b%@`).
            encode_compound_text_utf8(truncate_utf8_bytes(utf8, max_bytes.saturating_sub(6)))
        }
    }
}

pub fn parse_wm_class(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut parts = raw.split('\0');
    let instance = parts.next().unwrap_or("");
    let res_class = parts.next().unwrap_or("");
    if !res_class.is_empty() {
        res_class.to_string()
    } else {
        instance.to_string()
    }
}

pub fn key_mods_from_x11_state(state: u16) -> u32 {
    let mut mods = 0u32;
    if (state & 0x0001) != 0 {
        mods |= modifier::SHIFT;
    }
    if (state & 0x0002) != 0 {
        mods |= modifier::LOCK;
    }
    if (state & 0x0004) != 0 {
        mods |= modifier::CTRL;
    }
    if (state & 0x0008) != 0 {
        mods |= modifier::ALT;
    }
    if (state & 0x0040) != 0 {
        mods |= modifier::SUPER;
    }
    if (state & 0x1f00) != 0 {
        mods |= modifier::NO_TAP;
    }
    mods
}

pub fn parse_xkb_rules_names(raw: &str) -> XkbRuleNamesData {
    let mut out = XkbRuleNamesData::default();
    let mut parts = raw.split('\0');
    if let Some(s) = parts.next() {
        out.rules = s.to_string();
    }
    if let Some(s) = parts.next() {
        out.model = s.to_string();
    }
    if let Some(s) = parts.next() {
        out.layout = s.to_string();
    }
    if let Some(s) = parts.next() {
        out.variant = s.to_string();
    }
    if let Some(s) = parts.next() {
        out.options = s.to_string();
    }
    out
}

pub fn build_locales_reply(env_locale: &str) -> String {
    let mut locales: Vec<String> = [
        "C", "POSIX", "en", "en_US", "en_GB", "en_AU", "en_CA", "zh", "zh_CN", "zh_TW", "zh_HK",
        "zh_SG", "ja", "ja_JP", "ko", "ko_KR", "fr", "fr_FR", "fr_CA", "de", "de_DE", "de_AT",
        "de_CH", "es", "es_ES", "es_MX", "pt", "pt_BR", "pt_PT", "it", "it_IT", "nl", "nl_NL",
        "pl", "pl_PL", "ru", "ru_RU", "sv", "sv_SE", "tr", "tr_TR", "vi", "vi_VN", "th", "th_TH",
        "uk", "uk_UA", "cs", "cs_CZ",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    let mut maybe_add = |mut loc: &str| {
        if loc.is_empty() {
            return;
        }
        if let Some(cut) = loc.find(['.', '@']) {
            loc = &loc[..cut];
        }
        if loc.is_empty() || loc.len() > 32 {
            return;
        }
        if !loc
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            return;
        }
        if !locales.iter().any(|x| x == loc) {
            locales.push(loc.to_string());
        }
        if let Some(under) = loc.find('_') {
            if under > 0 {
                let lang = &loc[..under];
                if !locales.iter().any(|x| x == lang) {
                    locales.push(lang.to_string());
                }
            }
        }
    };

    if !env_locale.is_empty() {
        maybe_add(env_locale);
    } else {
        for var in ["LC_ALL", "LC_CTYPE", "LANG"] {
            if let Ok(v) = std::env::var(var) {
                if !v.is_empty() {
                    maybe_add(&v);
                    break;
                }
            }
        }
    }

    format!("@locale={}", locales.join(","))
}

fn keysym_to_upper(ks: u32) -> u32 {
    #[cfg(has_system_libs)]
    {
        // SAFETY: `xkb_keysym_to_upper` is a pure value-to-value lookup with no pointer arguments.
        unsafe { xkb::xkb_keysym_to_upper(ks) }
    }
    #[cfg(not(has_system_libs))]
    {
        if (b'a' as u32..=b'z' as u32).contains(&ks) {
            ks - 32
        } else {
            ks
        }
    }
}

pub fn lookup_core_keysym(
    keysyms: &[u32],
    min_keycode: u8,
    max_keycode: u8,
    syms_per_keycode: u8,
    keycode: u8,
    state: u16,
) -> u32 {
    if syms_per_keycode == 0 || keycode < min_keycode || keycode > max_keycode {
        return 0;
    }
    let base = ((keycode - min_keycode) as usize) * (syms_per_keycode as usize);
    if base >= keysyms.len() {
        return 0;
    }
    let sym_at = |col: usize| -> u32 {
        if col >= syms_per_keycode as usize || base + col >= keysyms.len() {
            0
        } else {
            keysyms[base + col]
        }
    };

    let group = ((state >> 13) & 0x03) as usize;
    let col_base = if group > 0 && group * 2 < syms_per_keycode as usize && sym_at(group * 2) != 0 {
        group * 2
    } else {
        0
    };

    let col0 = sym_at(col_base);
    let col1 = sym_at(col_base + 1);
    if col0 == 0 && col1 == 0 {
        return 0;
    }

    let shifted = (state & 0x0001) != 0;
    let locked = (state & 0x0002) != 0;
    let num_lock = (state & 0x0010) != 0;
    let is_keypad_nav = (KEY_KP_HOME..=KEY_KP_DELETE).contains(&col0);

    if num_lock && is_keypad_nav && col1 != 0 {
        return if shifted { col0 } else { col1 };
    }
    if shifted {
        return if col1 != 0 {
            col1
        } else {
            keysym_to_upper(col0)
        };
    }
    if locked {
        return keysym_to_upper(col0);
    }
    col0
}

pub fn parse_x11_key_event(bytes: &[u8], order: ByteOrder) -> Option<X11KeyEventData> {
    if bytes.len() < 32 {
        return None;
    }
    let mut r = WireReader::new(&bytes[..32], order);
    let ev = X11KeyEventData {
        response_type: r.read_u8()?,
        detail: r.read_u8()?,
        sequence: r.read_u16()?,
        time: r.read_u32()?,
        root: r.read_u32()?,
        event: r.read_u32()?,
        child: r.read_u32()?,
        root_x: r.read_i16()?,
        root_y: r.read_i16()?,
        event_x: r.read_i16()?,
        event_y: r.read_i16()?,
        state: r.read_u16()?,
        same_screen: r.read_u8()?,
    };
    let _pad = r.read_u8()?;
    Some(ev)
}

pub fn serialize_x11_key_event(ev: &X11KeyEventData, order: ByteOrder) -> [u8; 32] {
    let mut w = WireWriter::new(order);
    w.write_u8(ev.response_type);
    w.write_u8(ev.detail);
    w.write_u16(ev.sequence);
    w.write_u32(ev.time);
    w.write_u32(ev.root);
    w.write_u32(ev.event);
    w.write_u32(ev.child);
    w.write_i16(ev.root_x);
    w.write_i16(ev.root_y);
    w.write_i16(ev.event_x);
    w.write_i16(ev.event_y);
    w.write_u16(ev.state);
    w.write_u8(ev.same_screen);
    w.write_u8(0);
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&w.bytes()[..32]);
    arr
}

pub(crate) struct AttrSpec {
    pub(crate) id: u16,
    pub(crate) attr_type: u16,
    pub(crate) name: &'static str,
}

pub(crate) const IM_ATTRS: &[AttrSpec] = &[AttrSpec {
    id: IM_ATTR_QUERY_INPUT_STYLE,
    attr_type: TYPE_XIM_STYLES,
    name: "queryInputStyle",
}];

pub(crate) const IC_ATTRS: &[AttrSpec] = &[
    AttrSpec {
        id: IC_ATTR_INPUT_STYLE,
        attr_type: TYPE_LONG,
        name: "inputStyle",
    },
    AttrSpec {
        id: IC_ATTR_CLIENT_WINDOW,
        attr_type: TYPE_WINDOW,
        name: "clientWindow",
    },
    AttrSpec {
        id: IC_ATTR_FOCUS_WINDOW,
        attr_type: TYPE_WINDOW,
        name: "focusWindow",
    },
    AttrSpec {
        id: IC_ATTR_FILTER_EVENTS,
        attr_type: TYPE_LONG,
        name: "filterEvents",
    },
    AttrSpec {
        id: IC_ATTR_PREEDIT_ATTRIBUTES,
        attr_type: TYPE_NESTED_LIST,
        name: "preeditAttributes",
    },
    AttrSpec {
        id: IC_ATTR_STATUS_ATTRIBUTES,
        attr_type: TYPE_NESTED_LIST,
        name: "statusAttributes",
    },
    AttrSpec {
        id: IC_ATTR_SPOT_LOCATION,
        attr_type: TYPE_X_POINT,
        name: "spotLocation",
    },
    AttrSpec {
        id: IC_ATTR_AREA,
        attr_type: TYPE_X_RECTANGLE,
        name: "area",
    },
    AttrSpec {
        id: IC_ATTR_AREA_NEEDED,
        attr_type: TYPE_X_RECTANGLE,
        name: "areaNeeded",
    },
    AttrSpec {
        id: IC_ATTR_FONT_SET,
        attr_type: TYPE_X_FONT_SET,
        name: "fontSet",
    },
    AttrSpec {
        id: IC_ATTR_FOREGROUND,
        attr_type: TYPE_LONG,
        name: "foreground",
    },
    AttrSpec {
        id: IC_ATTR_BACKGROUND,
        attr_type: TYPE_LONG,
        name: "background",
    },
    AttrSpec {
        id: IC_ATTR_LINE_SPACE,
        attr_type: TYPE_LONG,
        name: "lineSpace",
    },
    AttrSpec {
        id: IC_ATTR_SEPARATOR_OF_NESTED_LIST,
        attr_type: TYPE_SEPARATOR_OF_NESTED_LIST,
        name: "separatorofNestedList",
    },
    AttrSpec {
        id: IC_ATTR_PREEDIT_STATE,
        attr_type: TYPE_PREEDIT_STATE,
        name: "preeditState",
    },
    AttrSpec {
        id: IC_ATTR_RESET_STATE,
        attr_type: TYPE_RESET_STATE,
        name: "resetState",
    },
    AttrSpec {
        id: IC_ATTR_COLOR_MAP,
        attr_type: TYPE_LONG,
        name: "colorMap",
    },
    AttrSpec {
        id: IC_ATTR_STD_COLOR_MAP,
        attr_type: TYPE_LONG,
        name: "stdColorMap",
    },
    AttrSpec {
        id: IC_ATTR_BACKGROUND_PIXMAP,
        attr_type: TYPE_LONG,
        name: "backgroundPixmap",
    },
    AttrSpec {
        id: IC_ATTR_CURSOR,
        attr_type: TYPE_LONG,
        name: "cursor",
    },
    AttrSpec {
        id: IC_ATTR_RESOURCE_NAME,
        attr_type: TYPE_CHAR,
        name: "resourceName",
    },
    AttrSpec {
        id: IC_ATTR_RESOURCE_CLASS,
        attr_type: TYPE_CHAR,
        name: "resourceClass",
    },
];

pub(crate) fn append_attr_spec_list(w: &mut WireWriter, specs: &[AttrSpec]) {
    for s in specs {
        w.write_u16(s.id);
        w.write_u16(s.attr_type);
        w.write_u16(s.name.len() as u16);
        w.write_string(s.name);
        w.pad_to_4();
    }
}

pub(crate) fn write_attribute(w: &mut WireWriter, id: u16, value: &[u8]) {
    w.write_u16(id);
    w.write_u16(value.len() as u16);
    w.write_bytes(value);
    w.pad_to_4();
}
