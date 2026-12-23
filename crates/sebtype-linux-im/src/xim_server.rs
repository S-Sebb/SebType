// SebType Apache-2.0 self-owned XIM server (XMODIFIERS=@im=sebtype over raw libxcb + libxkbcommon).
// Written from scratch for SebType. Apache-2.0, SebType.
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use sebtype_core::{modifier, Field, Key, Lang};

use crate::app::{FrontendSink, PanelUpdate, SebTypeApp};
use crate::ui::x11_popup::CaretRect;

#[cfg(has_system_libs)]
use std::ffi::{c_char, c_int, c_void, CString};
#[cfg(has_system_libs)]
use std::fmt::Write as _;
#[cfg(has_system_libs)]
use std::fs;
#[cfg(has_system_libs)]
use std::ptr;

#[cfg(has_system_libs)]
use crate::ffi::libc_sys;
#[cfg(has_system_libs)]
use crate::ffi::systemd::{
    self, sd_event, sd_event_add_defer, sd_event_add_io, sd_event_add_time, sd_event_now,
    sd_event_source, sd_event_source_set_enabled, sd_event_source_set_time, SD_EVENT_ONESHOT,
};
#[cfg(has_system_libs)]
use crate::ffi::xcb;
#[cfg(has_system_libs)]
use crate::ffi::xkb;
#[cfg(has_system_libs)]
use crate::ui::popup_controller::{PopupBackend, PopupController};

pub mod xim {
    use super::*;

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
            Self { data, order, pos: 0 }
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

    pub fn encode_compound_text_utf8(utf8: &str) -> String {
        if utf8.is_empty() {
            return String::new();
        }
        let pure_ascii = utf8
            .bytes()
            .all(|c| (0x20..=0x7e).contains(&c) || c == b'\t' || c == b'\n');
        if pure_ascii {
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
            "C", "POSIX", "en", "en_US", "en_GB", "en_AU", "en_CA", "zh", "zh_CN", "zh_TW",
            "zh_HK", "zh_SG", "ja", "ja_JP", "ko", "ko_KR", "fr", "fr_FR", "fr_CA", "de", "de_DE",
            "de_AT", "de_CH", "es", "es_ES", "es_MX", "pt", "pt_BR", "pt_PT", "it", "it_IT", "nl",
            "nl_NL", "pl", "pl_PL", "ru", "ru_RU", "sv", "sv_SE", "tr", "tr_TR", "vi", "vi_VN",
            "th", "th_TH", "uk", "uk_UA", "cs", "cs_CZ",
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
        let col_base = if group > 0 && group * 2 < syms_per_keycode as usize && sym_at(group * 2) != 0
        {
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
            return if col1 != 0 { col1 } else { keysym_to_upper(col0) };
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
}

struct AttrSpec {
    id: u16,
    attr_type: u16,
    name: &'static str,
}

const IM_ATTRS: &[AttrSpec] = &[AttrSpec {
    id: xim::IM_ATTR_QUERY_INPUT_STYLE,
    attr_type: xim::TYPE_XIM_STYLES,
    name: "queryInputStyle",
}];

const IC_ATTRS: &[AttrSpec] = &[
    AttrSpec { id: xim::IC_ATTR_INPUT_STYLE, attr_type: xim::TYPE_LONG, name: "inputStyle" },
    AttrSpec { id: xim::IC_ATTR_CLIENT_WINDOW, attr_type: xim::TYPE_WINDOW, name: "clientWindow" },
    AttrSpec { id: xim::IC_ATTR_FOCUS_WINDOW, attr_type: xim::TYPE_WINDOW, name: "focusWindow" },
    AttrSpec { id: xim::IC_ATTR_FILTER_EVENTS, attr_type: xim::TYPE_LONG, name: "filterEvents" },
    AttrSpec { id: xim::IC_ATTR_PREEDIT_ATTRIBUTES, attr_type: xim::TYPE_NESTED_LIST, name: "preeditAttributes" },
    AttrSpec { id: xim::IC_ATTR_STATUS_ATTRIBUTES, attr_type: xim::TYPE_NESTED_LIST, name: "statusAttributes" },
    AttrSpec { id: xim::IC_ATTR_SPOT_LOCATION, attr_type: xim::TYPE_X_POINT, name: "spotLocation" },
    AttrSpec { id: xim::IC_ATTR_AREA, attr_type: xim::TYPE_X_RECTANGLE, name: "area" },
    AttrSpec { id: xim::IC_ATTR_AREA_NEEDED, attr_type: xim::TYPE_X_RECTANGLE, name: "areaNeeded" },
    AttrSpec { id: xim::IC_ATTR_FONT_SET, attr_type: xim::TYPE_X_FONT_SET, name: "fontSet" },
    AttrSpec { id: xim::IC_ATTR_FOREGROUND, attr_type: xim::TYPE_LONG, name: "foreground" },
    AttrSpec { id: xim::IC_ATTR_BACKGROUND, attr_type: xim::TYPE_LONG, name: "background" },
    AttrSpec { id: xim::IC_ATTR_LINE_SPACE, attr_type: xim::TYPE_LONG, name: "lineSpace" },
    AttrSpec { id: xim::IC_ATTR_SEPARATOR_OF_NESTED_LIST, attr_type: xim::TYPE_SEPARATOR_OF_NESTED_LIST, name: "separatorofNestedList" },
    AttrSpec { id: xim::IC_ATTR_PREEDIT_STATE, attr_type: xim::TYPE_PREEDIT_STATE, name: "preeditState" },
    AttrSpec { id: xim::IC_ATTR_RESET_STATE, attr_type: xim::TYPE_RESET_STATE, name: "resetState" },
    AttrSpec { id: xim::IC_ATTR_COLOR_MAP, attr_type: xim::TYPE_LONG, name: "colorMap" },
    AttrSpec { id: xim::IC_ATTR_STD_COLOR_MAP, attr_type: xim::TYPE_LONG, name: "stdColorMap" },
    AttrSpec { id: xim::IC_ATTR_BACKGROUND_PIXMAP, attr_type: xim::TYPE_LONG, name: "backgroundPixmap" },
    AttrSpec { id: xim::IC_ATTR_CURSOR, attr_type: xim::TYPE_LONG, name: "cursor" },
    AttrSpec { id: xim::IC_ATTR_RESOURCE_NAME, attr_type: xim::TYPE_CHAR, name: "resourceName" },
    AttrSpec { id: xim::IC_ATTR_RESOURCE_CLASS, attr_type: xim::TYPE_CHAR, name: "resourceClass" },
];

fn append_attr_spec_list(w: &mut xim::WireWriter, specs: &[AttrSpec]) {
    for s in specs {
        w.write_u16(s.id);
        w.write_u16(s.attr_type);
        w.write_u16(s.name.len() as u16);
        w.write_string(s.name);
        w.pad_to_4();
    }
}

fn write_attribute(w: &mut xim::WireWriter, id: u16, value: &[u8]) {
    w.write_u16(id);
    w.write_u16(value.len() as u16);
    w.write_bytes(value);
    w.pad_to_4();
}

pub trait XimTransportSink {
    fn send_packet(&self, client_id: u32, packet: &[u8]);
    fn close_client(&self, client_id: u32);
    fn resolve_client_app(&self, client_window: u32, focus_window: u32) -> String;
    fn resolve_caret_rect(
        &self,
        target_window: u32,
        has_spot: bool,
        spot_x: i16,
        spot_y: i16,
        for_notice: bool,
    ) -> CaretRect;
    fn translate_keycode(&self, keycode: u8, state: u16) -> u32;
    fn on_popup_update(&self, update: &PanelUpdate, caret: CaretRect);
    fn on_popup_reposition(&self, caret: CaretRect);
    fn on_popup_hide(&self);
    fn on_popup_hide_notice(&self);
}

struct InputContext {
    icid: u16,
    imid: u16,
    input_style: u32,
    client_window: u32,
    focus_window: u32,
    has_spot: bool,
    spot_x: i16,
    spot_y: i16,
    area_x: i16,
    area_y: i16,
    area_w: u16,
    area_h: u16,
    foreground: u32,
    background: u32,
    line_space: u32,
    program: String,
    named_app: bool,
    focus_resolve_tried: bool,
    forwarded_keys: HashSet<u8>,
    swallowed_keys: HashSet<u8>,
}

impl InputContext {
    fn new(imid: u16, icid: u16) -> Self {
        Self {
            icid,
            imid,
            input_style: xim::STYLE_PREEDIT_NOTHING | xim::STYLE_STATUS_NOTHING,
            client_window: 0,
            focus_window: 0,
            has_spot: false,
            spot_x: 0,
            spot_y: 0,
            area_x: 0,
            area_y: 0,
            area_w: 0,
            area_h: 0,
            foreground: 0,
            background: 0,
            line_space: 0,
            program: String::new(),
            named_app: false,
            focus_resolve_tried: false,
            forwarded_keys: HashSet::new(),
            swallowed_keys: HashSet::new(),
        }
    }
}

#[allow(dead_code)]
struct InputMethod {
    imid: u16,
    _locale: String,
    encoding: xim::TextEncoding,
    next_ic_id: u16,
    ics: HashMap<u16, InputContext>,
}

#[allow(dead_code)]
struct ClientState {
    client_id: u32,
    byte_order: xim::ByteOrder,
    connected: bool,
    next_im_id: u16,
    ims: HashMap<u16, InputMethod>,
}

struct ProtocolState {
    clients: HashMap<u32, ClientState>,
    focused_client_id: u32,
    focused_im_id: u16,
    focused_ic_id: u16,
}

struct SyncReplyGuard<'a> {
    proto: &'a XimProtocol,
    client_id: u32,
    imid: u16,
    icid: u16,
    active: bool,
}

impl Drop for SyncReplyGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.proto
                .send_sync_reply_if_connected(self.client_id, self.imid, self.icid);
        }
    }
}

pub struct XimProtocol {
    app: Rc<SebTypeApp>,
    sink: RefCell<Weak<dyn XimTransportSink>>,
    state: RefCell<ProtocolState>,
}

impl XimProtocol {
    pub fn new(app: Rc<SebTypeApp>, sink: Weak<dyn XimTransportSink>) -> Rc<Self> {
        Rc::new(Self {
            app,
            sink: RefCell::new(sink),
            state: RefCell::new(ProtocolState {
                clients: HashMap::new(),
                focused_client_id: 0,
                focused_im_id: 0,
                focused_ic_id: 0,
            }),
        })
    }

    pub fn set_sink(&self, sink: Weak<dyn XimTransportSink>) {
        *self.sink.borrow_mut() = sink;
    }

    fn sink(&self) -> Option<Rc<dyn XimTransportSink>> {
        self.sink.borrow().upgrade()
    }

    pub fn client_count(&self) -> usize {
        self.state.borrow().clients.len()
    }

    pub fn im_count(&self) -> usize {
        self.state
            .borrow()
            .clients
            .values()
            .map(|c| c.ims.len())
            .sum()
    }

    pub fn ic_count(&self) -> usize {
        self.state
            .borrow()
            .clients
            .values()
            .flat_map(|c| c.ims.values())
            .map(|im| im.ics.len())
            .sum()
    }

    pub fn has_focused_ic(&self) -> bool {
        let st = self.state.borrow();
        st.focused_client_id != 0 && st.focused_im_id != 0 && st.focused_ic_id != 0
    }

    pub fn focused_client_id(&self) -> u32 {
        self.state.borrow().focused_client_id
    }

    pub fn add_client(self: &Rc<Self>, client_id: u32) {
        if client_id == 0 {
            return;
        }
        if self.state.borrow().clients.contains_key(&client_id) {
            self.remove_client(client_id);
        }
        self.state.borrow_mut().clients.insert(
            client_id,
            ClientState {
                client_id,
                byte_order: xim::ByteOrder::Little,
                connected: false,
                next_im_id: 1,
                ims: HashMap::new(),
            },
        );
    }

    pub fn remove_client(self: &Rc<Self>, client_id: u32) {
        let was_focused = self.state.borrow().focused_client_id == client_id;
        if was_focused {
            self.unfocus_current(false);
        }
        let to_forget: Vec<String> = {
            let mut st = self.state.borrow_mut();
            let Some(c) = st.clients.remove(&client_id) else {
                return;
            };
            c.ims
                .into_values()
                .flat_map(|im| im.ics.into_values())
                .filter(|ic| !ic.named_app && !ic.program.is_empty())
                .map(|ic| ic.program)
                .collect()
        };
        for prog in to_forget {
            self.app.forget_app(&prog);
        }
    }

    pub fn clear_all(self: &Rc<Self>) {
        if self.has_focused_ic() {
            self.unfocus_current(false);
        }
        let to_forget: Vec<String> = {
            let mut st = self.state.borrow_mut();
            st.clients
                .drain()
                .flat_map(|(_, c)| c.ims.into_values())
                .flat_map(|im| im.ics.into_values())
                .filter(|ic| !ic.named_app && !ic.program.is_empty())
                .map(|ic| ic.program)
                .collect()
        };
        for prog in to_forget {
            self.app.forget_app(&prog);
        }
    }

    pub fn on_soft_restart(self: &Rc<Self>) {
        if self.has_focused_ic() {
            self.unfocus_current(false);
        }
    }

    fn send_sync_reply_if_connected(&self, client_id: u32, imid: u16, icid: u16) {
        let order = {
            let st = self.state.borrow();
            st.clients.get(&client_id).map(|c| c.byte_order)
        };
        let (Some(order), Some(sink)) = (order, self.sink()) else {
            return;
        };
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        sink.send_packet(client_id, &w.finish_packet(xim::OP_SYNC_REPLY, 0));
    }

    fn send_error(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        imid: u16,
        icid: u16,
        error_code: u16,
        detail: &str,
    ) {
        let Some(sink) = self.sink() else {
            return;
        };
        let mut flags = 0u16;
        if imid != 0 {
            flags |= xim::ERROR_FLAG_IM_VALID;
        }
        if icid != 0 {
            flags |= xim::ERROR_FLAG_IC_VALID;
        }
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u16(flags);
        w.write_u16(error_code);
        w.write_u16(detail.len() as u16);
        w.write_u16(0);
        w.write_string(detail);
        w.pad_to_4();
        sink.send_packet(client_id, &w.finish_packet(xim::OP_ERROR, 0));
    }

    fn send_commit(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        imid: u16,
        encoding: xim::TextEncoding,
        icid: u16,
        utf8: &str,
    ) {
        let Some(sink) = self.sink() else {
            return;
        };
        if utf8.is_empty() {
            return;
        }
        let encoded = xim::encode_text(utf8, encoding);
        if encoded.is_empty() || encoded.len() > 0xfff0 {
            return;
        }
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u16(xim::COMMIT_FLAG_LOOKUP_CHARS);
        w.write_u16(encoded.len() as u16);
        w.write_string(&encoded);
        w.pad_to_4();
        sink.send_packet(client_id, &w.finish_packet(xim::OP_COMMIT, 0));
    }

    fn send_forward_event_back(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        imid: u16,
        icid: u16,
        serial: u16,
        wire_event: &[u8],
    ) {
        let Some(sink) = self.sink() else {
            return;
        };
        if wire_event.len() < 32 {
            return;
        }
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u16(0);
        w.write_u16(serial);
        w.write_bytes(&wire_event[..32]);
        sink.send_packet(client_id, &w.finish_packet(xim::OP_FORWARD_EVENT, 0));
    }

    fn send_set_event_mask(&self, client_id: u32, order: xim::ByteOrder, imid: u16, icid: u16) {
        let Some(sink) = self.sink() else {
            return;
        };
        let mask = xim::X11_KEY_PRESS_MASK | xim::X11_KEY_RELEASE_MASK;
        let mut w = xim::WireWriter::new(order);
        w.write_u16(imid);
        w.write_u16(icid);
        w.write_u32(mask);
        w.write_u32(mask);
        sink.send_packet(client_id, &w.finish_packet(xim::OP_SET_EVENT_MASK, 0));
    }

    pub fn handle_packet(self: &Rc<Self>, client_id: u32, raw_packet: &[u8]) {
        if raw_packet.len() < 4 {
            return;
        }
        let major = raw_packet[0];

        let (order, connected) = {
            let mut st = self.state.borrow_mut();
            let Some(client) = st.clients.get_mut(&client_id) else {
                return;
            };
            if major == xim::OP_CONNECT {
                if raw_packet.len() < 8 {
                    return;
                }
                match raw_packet[4] {
                    0x42 => client.byte_order = xim::ByteOrder::Big,
                    0x6c => client.byte_order = xim::ByteOrder::Little,
                    _ => return,
                }
            }
            (client.byte_order, client.connected)
        };

        let length_units = match order {
            xim::ByteOrder::Big => u16::from_be_bytes([raw_packet[2], raw_packet[3]]),
            xim::ByteOrder::Little => u16::from_le_bytes([raw_packet[2], raw_packet[3]]),
        };
        let payload_bytes = (length_units as usize) * 4;
        if 4 + payload_bytes > raw_packet.len() {
            if major == xim::OP_FORWARD_EVENT && raw_packet.len() >= 10 {
                let mut tr = xim::WireReader::new(&raw_packet[4..10], order);
                if let (Some(imid), Some(icid), Some(flag)) = (tr.read_u16(), tr.read_u16(), tr.read_u16()) {
                    let _sync_guard = SyncReplyGuard {
                        proto: self,
                        client_id,
                        imid,
                        icid,
                        active: (flag & xim::FORWARD_FLAG_SYNCHRONOUS) != 0,
                    };
                    if connected {
                        self.send_error(
                            client_id,
                            order,
                            imid,
                            icid,
                            xim::ERROR_BAD_PROTOCOL,
                            "truncated XIM_FORWARD_EVENT",
                        );
                    }
                    return;
                }
            }
            if connected {
                self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "truncated packet");
            }
            return;
        }

        let mut reader = xim::WireReader::new(&raw_packet[4..4 + payload_bytes], order);
        match major {
            xim::OP_CONNECT => self.handle_connect(client_id, order, &mut reader),
            xim::OP_DISCONNECT => self.handle_disconnect(client_id, order),
            xim::OP_OPEN => self.handle_open(client_id, order, &mut reader),
            xim::OP_CLOSE => self.handle_close(client_id, order, &mut reader),
            xim::OP_TRIGGER_NOTIFY => self.handle_trigger_notify(client_id, order, &mut reader),
            xim::OP_ENCODING_NEGOTIATION => self.handle_encoding_negotiation(client_id, order, &mut reader),
            xim::OP_QUERY_EXTENSION => self.handle_query_extension(client_id, order, &mut reader),
            xim::OP_GET_IM_VALUES => self.handle_get_im_values(client_id, order, &mut reader),
            xim::OP_CREATE_IC => self.handle_create_ic(client_id, order, &mut reader),
            xim::OP_DESTROY_IC => self.handle_destroy_ic(client_id, order, &mut reader),
            xim::OP_SET_IC_VALUES => self.handle_set_ic_values(client_id, order, &mut reader),
            xim::OP_GET_IC_VALUES => self.handle_get_ic_values(client_id, order, &mut reader),
            xim::OP_SET_IC_FOCUS => self.handle_set_ic_focus(client_id, &mut reader),
            xim::OP_UNSET_IC_FOCUS => self.handle_unset_ic_focus(client_id, &mut reader),
            xim::OP_FORWARD_EVENT => self.handle_forward_event(client_id, order, &mut reader),
            xim::OP_SYNC => self.handle_sync(client_id, &mut reader),
            xim::OP_SYNC_REPLY => {}
            xim::OP_RESET_IC => self.handle_reset_ic(client_id, order, &mut reader),
            _ => {
                if connected {
                    self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "unsupported opcode");
                }
            }
        }
    }

    fn handle_connect(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        if reader.read_u8().is_none()
            || reader.read_u8().is_none()
            || reader.read_u16().is_none()
            || reader.read_u16().is_none()
            || reader.read_u16().is_none()
        {
            return;
        }
        if let Some(c) = self.state.borrow_mut().clients.get_mut(&client_id) {
            c.connected = true;
        }
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(1);
            w.write_u16(0);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_CONNECT_REPLY, 0));
        }
    }

    fn handle_disconnect(self: &Rc<Self>, client_id: u32, order: xim::ByteOrder) {
        if let Some(sink) = self.sink() {
            let w = xim::WireWriter::new(order);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_DISCONNECT_REPLY, 0));
        }
        self.remove_client(client_id);
        if let Some(sink) = self.sink() {
            sink.close_client(client_id);
        }
    }

    fn handle_open(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let Some(locale) = reader.read_str8() else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_OPEN");
            return;
        };
        let imid = {
            let mut st = self.state.borrow_mut();
            let Some(client) = st.clients.get_mut(&client_id) else {
                return;
            };
            if client.ims.len() >= 65534 {
                drop(st);
                self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_SOMETHING, "too many open IMs");
                return;
            }
            let mut id = client.next_im_id;
            client.next_im_id = client.next_im_id.wrapping_add(1);
            if id == 0 {
                id = client.next_im_id;
                client.next_im_id = client.next_im_id.wrapping_add(1);
            }
            while client.ims.contains_key(&id) {
                id = client.next_im_id;
                client.next_im_id = client.next_im_id.wrapping_add(1);
                if id == 0 {
                    id = client.next_im_id;
                    client.next_im_id = client.next_im_id.wrapping_add(1);
                }
            }
            client.ims.insert(
                id,
                InputMethod {
                    imid: id,
                    _locale: locale,
                    encoding: xim::TextEncoding::CompoundText,
                    next_ic_id: 1,
                    ics: HashMap::new(),
                },
            );
            id
        };

        if let Some(sink) = self.sink() {
            let mut im_attrs = xim::WireWriter::new(order);
            append_attr_spec_list(&mut im_attrs, IM_ATTRS);
            let mut ic_attrs = xim::WireWriter::new(order);
            append_attr_spec_list(&mut ic_attrs, IC_ATTRS);

            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(im_attrs.size() as u16);
            w.write_bytes(im_attrs.bytes());
            w.write_u16(ic_attrs.size() as u16);
            w.write_u16(0);
            w.write_bytes(ic_attrs.bytes());
            sink.send_packet(client_id, &w.finish_packet(xim::OP_OPEN_REPLY, 0));
        }
    }

    fn handle_close(self: &Rc<Self>, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let Some(imid) = reader.read_u16() else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_CLOSE");
            return;
        };
        let was_focused = {
            let st = self.state.borrow();
            st.focused_client_id == client_id && st.focused_im_id == imid
        };
        if was_focused {
            self.unfocus_current(false);
        }
        let to_forget: Vec<String> = {
            let mut st = self.state.borrow_mut();
            st.clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.remove(&imid))
                .map(|im| {
                    im.ics
                        .into_values()
                        .filter(|ic| !ic.named_app && !ic.program.is_empty())
                        .map(|ic| ic.program)
                        .collect()
                })
                .unwrap_or_default()
        };
        for prog in to_forget {
            self.app.forget_app(&prog);
        }
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(0);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_CLOSE_REPLY, 0));
        }
    }

    fn handle_trigger_notify(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            return;
        };
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_TRIGGER_NOTIFY_REPLY, 0));
        }
    }

    fn handle_encoding_negotiation(
        &self,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(names_len)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_ENCODING_NEGOTIATION");
            return;
        };
        let Some(names_span) = reader.read_bytes(names_len as usize) else {
            self.send_error(client_id, order, imid, 0, xim::ERROR_BAD_PROTOCOL, "truncated encoding list");
            return;
        };

        let mut utf8_idx: i16 = -1;
        let mut ct_idx: i16 = -1;
        let mut nr = xim::WireReader::new(names_span, order);
        let mut idx: i16 = 0;
        while nr.remaining() > 0 {
            let Some(enc) = nr.read_str8() else { break };
            if enc == "UTF8_STRING" && utf8_idx < 0 {
                utf8_idx = idx;
            } else if enc == "COMPOUND_TEXT" && ct_idx < 0 {
                ct_idx = idx;
            }
            idx += 1;
        }

        let (encoding, chosen_idx) = if utf8_idx >= 0 {
            (xim::TextEncoding::Utf8String, utf8_idx)
        } else if ct_idx >= 0 {
            (xim::TextEncoding::CompoundText, ct_idx)
        } else {
            (xim::TextEncoding::CompoundText, -1)
        };

        let found = {
            let mut st = self.state.borrow_mut();
            if let Some(im) = st.clients.get_mut(&client_id).and_then(|c| c.ims.get_mut(&imid)) {
                im.encoding = encoding;
                true
            } else {
                false
            }
        };
        if !found {
            self.send_error(client_id, order, imid, 0, xim::ERROR_BAD_SOMETHING, "unknown imid");
            return;
        }

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(0);
            w.write_i16(chosen_idx);
            w.write_u16(0);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_ENCODING_NEGOTIATION_REPLY, 0));
        }
    }

    fn handle_query_extension(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(_ext_len)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_QUERY_EXTENSION");
            return;
        };
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(0);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_QUERY_EXTENSION_REPLY, 0));
        }
    }

    fn handle_get_im_values(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(ids_len)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_GET_IM_VALUES");
            return;
        };
        let Some(ids_span) = reader.read_bytes(ids_len as usize) else {
            self.send_error(client_id, order, imid, 0, xim::ERROR_BAD_PROTOCOL, "truncated im attribute ids");
            return;
        };
        let exists = self
            .state
            .borrow()
            .clients
            .get(&client_id)
            .map(|c| c.ims.contains_key(&imid))
            .unwrap_or(false);
        if !exists {
            self.send_error(client_id, order, imid, 0, xim::ERROR_BAD_SOMETHING, "unknown imid");
            return;
        }

        let mut attrs = xim::WireWriter::new(order);
        let mut ir = xim::WireReader::new(ids_span, order);
        while ir.remaining() >= 2 {
            let Some(attr_id) = ir.read_u16() else { break };
            if attr_id == xim::IM_ATTR_QUERY_INPUT_STYLE {
                const STYLES: &[u32] = &[
                    xim::STYLE_PREEDIT_POSITION | xim::STYLE_STATUS_NOTHING,
                    xim::STYLE_PREEDIT_POSITION | xim::STYLE_STATUS_NONE,
                    xim::STYLE_PREEDIT_NOTHING | xim::STYLE_STATUS_NOTHING,
                    xim::STYLE_PREEDIT_NOTHING | xim::STYLE_STATUS_NONE,
                    xim::STYLE_PREEDIT_NONE | xim::STYLE_STATUS_NONE,
                ];
                let mut val = xim::WireWriter::new(order);
                val.write_u16(STYLES.len() as u16);
                val.write_u16(0);
                for &st in STYLES {
                    val.write_u32(st);
                }
                write_attribute(&mut attrs, xim::IM_ATTR_QUERY_INPUT_STYLE, val.bytes());
            }
        }

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(attrs.size() as u16);
            w.write_bytes(attrs.bytes());
            sink.send_packet(client_id, &w.finish_packet(xim::OP_GET_IM_VALUES_REPLY, 0));
        }
    }

    fn parse_ic_attributes(
        reader: &mut xim::WireReader<'_>,
        ic: &mut InputContext,
        spot_changed: &mut bool,
        window_changed: &mut bool,
        depth: i32,
    ) {
        if depth > 4 {
            return;
        }
        while reader.remaining() >= 4 {
            let (Some(attr_id), Some(val_len)) = (reader.read_u16(), reader.read_u16()) else {
                break;
            };
            let Some(val_bytes) = reader.read_bytes(val_len as usize) else {
                break;
            };
            let _ = reader.skip(xim::pad4(val_len as usize));
            let mut vr = xim::WireReader::new(val_bytes, reader.order());
            match attr_id {
                xim::IC_ATTR_INPUT_STYLE => {
                    if let Some(v) = vr.read_u32() {
                        ic.input_style = v;
                    }
                }
                xim::IC_ATTR_CLIENT_WINDOW => {
                    if let Some(v) = vr.read_u32() {
                        if v != ic.client_window {
                            ic.client_window = v;
                            *window_changed = true;
                        }
                    }
                }
                xim::IC_ATTR_FOCUS_WINDOW => {
                    if let Some(v) = vr.read_u32() {
                        if v != ic.focus_window {
                            ic.focus_window = v;
                            *window_changed = true;
                        }
                    }
                }
                xim::IC_ATTR_PREEDIT_ATTRIBUTES | xim::IC_ATTR_STATUS_ATTRIBUTES => {
                    Self::parse_ic_attributes(&mut vr, ic, spot_changed, window_changed, depth + 1);
                }
                xim::IC_ATTR_SPOT_LOCATION => {
                    if let (Some(x), Some(y)) = (vr.read_i16(), vr.read_i16()) {
                        if !ic.has_spot || ic.spot_x != x || ic.spot_y != y {
                            ic.has_spot = true;
                            ic.spot_x = x;
                            ic.spot_y = y;
                            *spot_changed = true;
                        }
                    }
                }
                xim::IC_ATTR_AREA => {
                    if let (Some(x), Some(y), Some(w), Some(h)) =
                        (vr.read_i16(), vr.read_i16(), vr.read_u16(), vr.read_u16())
                    {
                        ic.area_x = x;
                        ic.area_y = y;
                        ic.area_w = w;
                        ic.area_h = h;
                    }
                }
                xim::IC_ATTR_FOREGROUND => {
                    if let Some(v) = vr.read_u32() {
                        ic.foreground = v;
                    }
                }
                xim::IC_ATTR_BACKGROUND => {
                    if let Some(v) = vr.read_u32() {
                        ic.background = v;
                    }
                }
                xim::IC_ATTR_LINE_SPACE => {
                    if let Some(v) = vr.read_u32() {
                        ic.line_space = v;
                    }
                }
                _ => {}
            }
        }
    }

    fn resolve_ic_app(&self, client_id: u32, ic: &mut InputContext) -> Option<String> {
        let resolved = if let Some(sink) = self.sink() {
            if ic.client_window != 0 || ic.focus_window != 0 {
                sink.resolve_client_app(ic.client_window, ic.focus_window)
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        if !resolved.is_empty() {
            let old = if !ic.named_app && !ic.program.is_empty() {
                Some(std::mem::take(&mut ic.program))
            } else {
                None
            };
            ic.program = resolved;
            ic.named_app = true;
            old
        } else {
            if ic.program.is_empty() {
                ic.program = format!("xim-ic-{}-{}-{}", client_id, ic.imid, ic.icid);
                ic.named_app = false;
            }
            None
        }
    }

    fn handle_create_ic(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(attrs_len)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_CREATE_IC");
            return;
        };
        let Some(attrs_span) = reader.read_bytes(attrs_len as usize) else {
            self.send_error(client_id, order, imid, 0, xim::ERROR_BAD_PROTOCOL, "truncated ic attributes");
            return;
        };

        let icid = {
            let mut st = self.state.borrow_mut();
            let Some(im) = st.clients.get_mut(&client_id).and_then(|c| c.ims.get_mut(&imid)) else {
                drop(st);
                self.send_error(client_id, order, imid, 0, xim::ERROR_BAD_SOMETHING, "unknown imid");
                return;
            };
            if im.ics.len() >= 65534 {
                drop(st);
                self.send_error(client_id, order, imid, 0, xim::ERROR_BAD_SOMETHING, "too many open ICs");
                return;
            }
            let mut id = im.next_ic_id;
            im.next_ic_id = im.next_ic_id.wrapping_add(1);
            if id == 0 {
                id = im.next_ic_id;
                im.next_ic_id = im.next_ic_id.wrapping_add(1);
            }
            while im.ics.contains_key(&id) {
                id = im.next_ic_id;
                im.next_ic_id = im.next_ic_id.wrapping_add(1);
                if id == 0 {
                    id = im.next_ic_id;
                    im.next_ic_id = im.next_ic_id.wrapping_add(1);
                }
            }
            id
        };

        let mut ic = InputContext::new(imid, icid);
        let mut spot_changed = false;
        let mut window_changed = false;
        let mut ar = xim::WireReader::new(attrs_span, order);
        Self::parse_ic_attributes(&mut ar, &mut ic, &mut spot_changed, &mut window_changed, 0);
        let to_forget = self.resolve_ic_app(client_id, &mut ic);
        if let Some(old) = to_forget {
            self.app.forget_app(&old);
        }

        if let Some(im) = self
            .state
            .borrow_mut()
            .clients
            .get_mut(&client_id)
            .and_then(|c| c.ims.get_mut(&imid))
        {
            im.ics.insert(icid, ic);
        }

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_CREATE_IC_REPLY, 0));
            self.send_set_event_mask(client_id, order, imid, icid);
        }
    }

    fn handle_destroy_ic(self: &Rc<Self>, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_DESTROY_IC");
            return;
        };
        let was_focused = {
            let st = self.state.borrow();
            st.focused_client_id == client_id && st.focused_im_id == imid && st.focused_ic_id == icid
        };
        if was_focused {
            self.unfocus_current(false);
        }
        let to_forget = {
            let mut st = self.state.borrow_mut();
            st.clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.get_mut(&imid))
                .and_then(|im| im.ics.remove(&icid))
                .and_then(|ic| {
                    if !ic.named_app && !ic.program.is_empty() {
                        Some(ic.program)
                    } else {
                        None
                    }
                })
        };
        if let Some(prog) = to_forget {
            self.app.forget_app(&prog);
        }
        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_DESTROY_IC_REPLY, 0));
        }
    }

    fn handle_set_ic_values(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid), Some(attrs_len), Some(_unused)) = (
            reader.read_u16(),
            reader.read_u16(),
            reader.read_u16(),
            reader.read_u16(),
        ) else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_SET_IC_VALUES");
            return;
        };
        let Some(attrs_span) = reader.read_bytes(attrs_len as usize) else {
            self.send_error(client_id, order, imid, icid, xim::ERROR_BAD_PROTOCOL, "truncated ic attributes");
            return;
        };

        let mut spot_changed = false;
        let mut window_changed = false;
        let (is_focused, win_info, spot_info) = {
            let mut st = self.state.borrow_mut();
            let is_focused = st.focused_client_id == client_id
                && st.focused_im_id == imid
                && st.focused_ic_id == icid;
            let Some(ic) = st
                .clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.get_mut(&imid))
                .and_then(|im| im.ics.get_mut(&icid))
            else {
                drop(st);
                self.send_error(client_id, order, imid, icid, xim::ERROR_BAD_SOMETHING, "unknown icid");
                return;
            };
            let mut ar = xim::WireReader::new(attrs_span, order);
            Self::parse_ic_attributes(&mut ar, ic, &mut spot_changed, &mut window_changed, 0);
            if window_changed {
                ic.focus_resolve_tried = false;
            }
            let win_info = if window_changed {
                Some((ic.client_window, ic.focus_window))
            } else {
                None
            };
            let spot_info = (
                if ic.focus_window != 0 { ic.focus_window } else { ic.client_window },
                ic.has_spot,
                ic.spot_x,
                ic.spot_y,
            );
            (is_focused, win_info, spot_info)
        };

        if let Some((cw, fw)) = win_info {
            let resolved = self
                .sink()
                .map(|s| {
                    if cw != 0 || fw != 0 {
                        s.resolve_client_app(cw, fw)
                    } else {
                        String::new()
                    }
                })
                .unwrap_or_default();
            let (old_forget, prog_named) = {
                let mut st = self.state.borrow_mut();
                if let Some(ic) = st
                    .clients
                    .get_mut(&client_id)
                    .and_then(|c| c.ims.get_mut(&imid))
                    .and_then(|im| im.ics.get_mut(&icid))
                {
                    let old = if !resolved.is_empty() {
                        let o = if !ic.named_app && !ic.program.is_empty() {
                            Some(std::mem::take(&mut ic.program))
                        } else {
                            None
                        };
                        ic.program = resolved;
                        ic.named_app = true;
                        o
                    } else {
                        None
                    };
                    (old, Some((ic.program.clone(), ic.named_app)))
                } else {
                    (None, None)
                }
            };
            if let Some(old) = old_forget {
                self.app.forget_app(&old);
            }
            if is_focused {
                if let Some((prog, named)) = prog_named {
                    self.app.focus_app(&prog, false);
                    self.app
                        .with_core_mut(|c| c.set_scope(&prog, named && !prog.is_empty()));
                }
            }
        }

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_SET_IC_VALUES_REPLY, 0));

            if is_focused && spot_changed && spot_info.1 {
                let caret = sink.resolve_caret_rect(spot_info.0, true, spot_info.2, spot_info.3, false);
                sink.on_popup_reposition(caret);
            }
        }
    }

    fn handle_get_ic_values(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid), Some(ids_len)) =
            (reader.read_u16(), reader.read_u16(), reader.read_u16())
        else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_GET_IC_VALUES");
            return;
        };
        let Some(ids_span) = reader.read_bytes(ids_len as usize) else {
            self.send_error(client_id, order, imid, icid, xim::ERROR_BAD_PROTOCOL, "truncated ic attribute ids");
            return;
        };

        let mut ids = Vec::new();
        let mut ir = xim::WireReader::new(ids_span, order);
        while ir.remaining() >= 2 {
            if let Some(id) = ir.read_u16() {
                ids.push(id);
            }
        }

        let attrs_bytes = {
            let st = self.state.borrow();
            let Some(ic) = st
                .clients
                .get(&client_id)
                .and_then(|c| c.ims.get(&imid))
                .and_then(|im| im.ics.get(&icid))
            else {
                drop(st);
                self.send_error(client_id, order, imid, icid, xim::ERROR_BAD_SOMETHING, "unknown icid");
                return;
            };

            let append_one = |dst: &mut xim::WireWriter, attr_id: u16| {
                let mut val = xim::WireWriter::new(order);
                match attr_id {
                    xim::IC_ATTR_FILTER_EVENTS => {
                        val.write_u32(xim::X11_KEY_PRESS_MASK | xim::X11_KEY_RELEASE_MASK);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_INPUT_STYLE => {
                        val.write_u32(ic.input_style);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_CLIENT_WINDOW => {
                        val.write_u32(ic.client_window);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_FOCUS_WINDOW => {
                        val.write_u32(ic.focus_window);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_SPOT_LOCATION => {
                        val.write_i16(ic.spot_x);
                        val.write_i16(ic.spot_y);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_AREA | xim::IC_ATTR_AREA_NEEDED => {
                        val.write_i16(ic.area_x);
                        val.write_i16(ic.area_y);
                        val.write_u16(ic.area_w);
                        val.write_u16(ic.area_h);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_FOREGROUND => {
                        val.write_u32(ic.foreground);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_BACKGROUND => {
                        val.write_u32(ic.background);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_LINE_SPACE => {
                        val.write_u32(ic.line_space);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_PREEDIT_STATE => {
                        val.write_u32(xim::PREEDIT_ENABLE);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    xim::IC_ATTR_RESET_STATE => {
                        val.write_u32(xim::RESET_INITIAL_STATE);
                        write_attribute(dst, attr_id, val.bytes());
                    }
                    _ => {}
                }
            };

            let mut attrs = xim::WireWriter::new(order);
            let mut i = 0;
            while i < ids.len() && attrs.size() < 0xf000 {
                let id = ids[i];
                if id == xim::IC_ATTR_PREEDIT_ATTRIBUTES || id == xim::IC_ATTR_STATUS_ATTRIBUTES {
                    let mut nested = xim::WireWriter::new(order);
                    i += 1;
                    while i < ids.len() && ids[i] != xim::IC_ATTR_SEPARATOR_OF_NESTED_LIST {
                        append_one(&mut nested, ids[i]);
                        i += 1;
                    }
                    write_attribute(&mut attrs, id, nested.bytes());
                } else if id != xim::IC_ATTR_SEPARATOR_OF_NESTED_LIST {
                    append_one(&mut attrs, id);
                }
                i += 1;
            }
            attrs.take_bytes()
        };

        if let Some(sink) = self.sink() {
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            w.write_u16(attrs_bytes.len() as u16);
            w.write_u16(0);
            w.write_bytes(&attrs_bytes);
            sink.send_packet(client_id, &w.finish_packet(xim::OP_GET_IC_VALUES_REPLY, 0));
        }
    }

    fn focus_ic(self: &Rc<Self>, client_id: u32, imid: u16, icid: u16) {
        {
            let st = self.state.borrow();
            if st.focused_client_id == client_id && st.focused_im_id == imid && st.focused_ic_id == icid {
                return;
            }
        }
        if self.has_focused_ic() {
            self.unfocus_current(true);
        }

        let needs_resolve = {
            let mut st = self.state.borrow_mut();
            let Some(ic) = st
                .clients
                .get_mut(&client_id)
                .and_then(|c| c.ims.get_mut(&imid))
                .and_then(|im| im.ics.get_mut(&icid))
            else {
                return;
            };
            if !ic.named_app && !ic.focus_resolve_tried {
                ic.focus_resolve_tried = true;
                Some((ic.client_window, ic.focus_window))
            } else {
                None
            }
        };

        if let Some((cw, fw)) = needs_resolve {
            let resolved = self
                .sink()
                .map(|s| if cw != 0 || fw != 0 { s.resolve_client_app(cw, fw) } else { String::new() })
                .unwrap_or_default();
            if !resolved.is_empty() {
                let old = {
                    let mut st = self.state.borrow_mut();
                    st.clients
                        .get_mut(&client_id)
                        .and_then(|c| c.ims.get_mut(&imid))
                        .and_then(|im| im.ics.get_mut(&icid))
                        .and_then(|ic| {
                            let o = if !ic.named_app && !ic.program.is_empty() {
                                Some(std::mem::take(&mut ic.program))
                            } else {
                                None
                            };
                            ic.program = resolved;
                            ic.named_app = true;
                            o
                        })
                };
                if let Some(o) = old {
                    self.app.forget_app(&o);
                }
            }
        }

        let (program, named_app) = {
            let mut st = self.state.borrow_mut();
            let Some(ic) = st
                .clients
                .get(&client_id)
                .and_then(|c| c.ims.get(&imid))
                .and_then(|im| im.ics.get(&icid))
            else {
                return;
            };
            let res = (ic.program.clone(), ic.named_app);
            st.focused_client_id = client_id;
            st.focused_im_id = imid;
            st.focused_ic_id = icid;
            res
        };

        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        self.app.set_active_frontend(&fe);
        self.app.focus_app(&program, false);
        self.app.with_core_mut(|c| {
            c.set_scope(&program, named_app && !program.is_empty());
            c.set_field(Field::Text, true);
        });
        self.app.update_status();
    }

    fn unfocus_current(self: &Rc<Self>, allow_commit: bool) {
        if !self.has_focused_ic() {
            return;
        }
        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        if allow_commit {
            self.app.with_core_mut(|c| c.focus_out());
            self.app.update(Some(&fe), false);
        } else {
            self.app.with_core_mut(|c| c.clear());
        }
        self.app.with_core_mut(|c| c.set_scope("", false));
        self.app.clear_active_frontend(&fe);
        if let Some(sink) = self.sink() {
            sink.on_popup_hide();
        }
        let mut st = self.state.borrow_mut();
        st.focused_client_id = 0;
        st.focused_im_id = 0;
        st.focused_ic_id = 0;
    }

    fn handle_set_ic_focus(self: &Rc<Self>, client_id: u32, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            return;
        };
        let exists = self
            .state
            .borrow()
            .clients
            .get(&client_id)
            .and_then(|c| c.ims.get(&imid))
            .map(|im| im.ics.contains_key(&icid))
            .unwrap_or(false);
        if exists {
            self.focus_ic(client_id, imid, icid);
        }
    }

    fn handle_unset_ic_focus(self: &Rc<Self>, client_id: u32, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            return;
        };
        let is_focused = {
            let st = self.state.borrow();
            st.focused_client_id == client_id && st.focused_im_id == imid && st.focused_ic_id == icid
        };
        if is_focused {
            self.unfocus_current(true);
        }
    }

    fn handle_forward_event(
        self: &Rc<Self>,
        client_id: u32,
        order: xim::ByteOrder,
        reader: &mut xim::WireReader<'_>,
    ) {
        let (Some(imid), Some(icid), Some(flag), Some(serial)) = (
            reader.read_u16(),
            reader.read_u16(),
            reader.read_u16(),
            reader.read_u16(),
        ) else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_FORWARD_EVENT");
            return;
        };

        let _sync_guard = SyncReplyGuard {
            proto: self,
            client_id,
            imid,
            icid,
            active: (flag & xim::FORWARD_FLAG_SYNCHRONOUS) != 0,
        };

        let Some(wire_event) = reader.read_bytes(32) else {
            self.send_error(client_id, order, imid, icid, xim::ERROR_BAD_PROTOCOL, "truncated XIM_FORWARD_EVENT");
            return;
        };
        let mut raw_ev_copy = [0u8; 32];
        raw_ev_copy.copy_from_slice(wire_event);

        let ic_exists = self
            .state
            .borrow()
            .clients
            .get(&client_id)
            .and_then(|c| c.ims.get(&imid))
            .map(|im| im.ics.contains_key(&icid))
            .unwrap_or(false);
        if !ic_exists {
            self.send_error(client_id, order, imid, icid, xim::ERROR_BAD_SOMETHING, "unknown icid");
            return;
        }

        let Some(ev) = xim::parse_x11_key_event(&raw_ev_copy, order) else {
            self.send_forward_event_back(client_id, order, imid, icid, serial, &raw_ev_copy);
            return;
        };

        let ev_type = ev.response_type & 0x7f;
        if ev_type != xim::X11_KEY_PRESS && ev_type != xim::X11_KEY_RELEASE {
            self.send_forward_event_back(client_id, order, imid, icid, serial, &raw_ev_copy);
            return;
        }

        let is_release = ev_type == xim::X11_KEY_RELEASE;
        self.focus_ic(client_id, imid, icid);

        let sym = self
            .sink()
            .map(|s| s.translate_keycode(ev.detail, ev.state))
            .unwrap_or(0);
        let mods = xim::key_mods_from_x11_state(ev.state);
        let key = Key::new(sym, mods, is_release);
        let fe: Rc<dyn FrontendSink> = Rc::clone(self) as Rc<dyn FrontendSink>;
        let taken = self.app.process_key(&key, Some(&fe));

        let (live_order, forward_back) = {
            let mut st = self.state.borrow_mut();
            let Some(live_client) = st.clients.get_mut(&client_id) else {
                return;
            };
            let live_order = live_client.byte_order;
            let live_ic = live_client
                .ims
                .get_mut(&imid)
                .and_then(|im| im.ics.get_mut(&icid));
            let fwd = if !is_release {
                if taken {
                    if let Some(ic) = live_ic {
                        ic.swallowed_keys.insert(ev.detail);
                    }
                    false
                } else {
                    if let Some(ic) = live_ic {
                        ic.forwarded_keys.insert(ev.detail);
                    }
                    true
                }
            } else if let Some(ic) = live_ic {
                if ic.forwarded_keys.remove(&ev.detail) {
                    true
                } else if ic.swallowed_keys.remove(&ev.detail) {
                    false
                } else {
                    !taken
                }
            } else {
                !taken
            };
            (live_order, fwd)
        };

        if forward_back {
            self.send_forward_event_back(client_id, live_order, imid, icid, serial, &raw_ev_copy);
        }
    }

    fn handle_sync(&self, client_id: u32, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            return;
        };
        self.send_sync_reply_if_connected(client_id, imid, icid);
    }

    fn handle_reset_ic(&self, client_id: u32, order: xim::ByteOrder, reader: &mut xim::WireReader<'_>) {
        let (Some(imid), Some(icid)) = (reader.read_u16(), reader.read_u16()) else {
            self.send_error(client_id, order, 0, 0, xim::ERROR_BAD_PROTOCOL, "malformed XIM_RESET_IC");
            return;
        };
        let (encoding, is_focused) = {
            let st = self.state.borrow();
            let Some(im) = st.clients.get(&client_id).and_then(|c| c.ims.get(&imid)) else {
                drop(st);
                self.send_error(client_id, order, imid, icid, xim::ERROR_BAD_SOMETHING, "unknown icid");
                return;
            };
            if !im.ics.contains_key(&icid) {
                drop(st);
                self.send_error(client_id, order, imid, icid, xim::ERROR_BAD_SOMETHING, "unknown icid");
                return;
            }
            let focused = st.focused_client_id == client_id
                && st.focused_im_id == imid
                && st.focused_ic_id == icid;
            (im.encoding, focused)
        };

        let committed = if is_focused {
            let c = self.app.with_core_mut(|core| {
                core.focus_out();
                core.take_commit()
            });
            if let Some(sink) = self.sink() {
                sink.on_popup_hide();
            }
            self.app.update_status();
            c
        } else {
            String::new()
        };

        if let Some(sink) = self.sink() {
            let encoded = xim::encode_text(&committed, encoding);
            let n = encoded.len().min(0xfff0);
            let mut w = xim::WireWriter::new(order);
            w.write_u16(imid);
            w.write_u16(icid);
            w.write_u16(n as u16);
            if n > 0 {
                w.write_bytes(&encoded.as_bytes()[..n]);
            }
            w.pad_to_4();
            sink.send_packet(client_id, &w.finish_packet(xim::OP_RESET_IC_REPLY, 0));
        }
    }
}

impl FrontendSink for XimProtocol {
    fn wants_preedit_in_panel(&self, _lang: Lang, _pinyin_row_setting: bool) -> bool {
        true
    }

    fn apply_update(&self, update: &PanelUpdate) {
        let info = {
            let st = self.state.borrow();
            if st.focused_client_id == 0 || st.focused_im_id == 0 || st.focused_ic_id == 0 {
                return;
            }
            let Some(client) = st.clients.get(&st.focused_client_id) else {
                return;
            };
            let Some(im) = client.ims.get(&st.focused_im_id) else {
                return;
            };
            let Some(ic) = im.ics.get(&st.focused_ic_id) else {
                return;
            };
            (
                st.focused_client_id,
                client.byte_order,
                st.focused_im_id,
                im.encoding,
                st.focused_ic_id,
                if ic.focus_window != 0 { ic.focus_window } else { ic.client_window },
                ic.has_spot,
                ic.spot_x,
                ic.spot_y,
            )
        };

        if !update.commit.is_empty() {
            self.send_commit(info.0, info.1, info.2, info.3, info.4, &update.commit);
        }
        if update.hold_panel {
            return;
        }
        let Some(sink) = self.sink() else {
            return;
        };
        let has_candidates = !update.page.is_empty()
            || (update.preedit_in_panel && !update.preedit.is_empty())
            || !update.aux.is_empty();
        let for_notice = !has_candidates && !update.notice.is_empty();
        let caret = sink.resolve_caret_rect(info.5, info.6, info.7, info.8, for_notice);
        sink.on_popup_update(update, caret);
    }

    fn hide_notice(&self) {
        if let Some(sink) = self.sink() {
            sink.on_popup_hide_notice();
        }
    }
}

#[cfg(has_system_libs)]
pub mod live {
    use super::*;

    const SERVER_ATOM_NAME: &[u8] = b"@server=sebtype\0";
    const ROTATING_PROP_ATOMS: usize = 64;
    const RECONNECT_BACKOFF_US: [u64; 3] = [2_000_000, 5_000_000, 10_000_000];

    fn read_proc_comm(pid: u32) -> String {
        if pid == 0 {
            return String::new();
        }
        fs::read_to_string(format!("/proc/{pid}/comm"))
            .ok()
            .and_then(|s| s.lines().next().map(|l| l.trim_end_matches(['\r', '\n']).to_string()))
            .unwrap_or_default()
    }

    struct ClientConn {
        _client_id: u32,
        client_comm_win: xcb::xcb_window_t,
        server_comm_win: xcb::xcb_window_t,
        rx_buffer: Vec<u8>,
        discard_until_final_chunk: bool,
    }

    struct XimServerState {
        started: bool,
        debug_registered: bool,
        conn: *mut xcb::xcb_connection_t,
        screen: *mut xcb::xcb_screen_t,
        server_win: xcb::xcb_window_t,
        io_source: *mut sd_event_source,
        drain_defer: *mut sd_event_source,
        reconnect_timer: *mut sd_event_source,
        reconnect_attempt: usize,

        atom_xim_servers: xcb::xcb_atom_t,
        atom_server: xcb::xcb_atom_t,
        atom_locales: xcb::xcb_atom_t,
        atom_transport: xcb::xcb_atom_t,
        atom_targets: xcb::xcb_atom_t,
        atom_xconnect: xcb::xcb_atom_t,
        atom_protocol: xcb::xcb_atom_t,
        atom_more_data: xcb::xcb_atom_t,
        atom_net_wm_pid: xcb::xcb_atom_t,
        atom_xkb_rules_names: xcb::xcb_atom_t,

        outgoing_prop_atoms: [xcb::xcb_atom_t; ROTATING_PROP_ATOMS],
        outgoing_prop_seq: usize,

        next_client_id: u32,
        clients_by_id: HashMap<u32, ClientConn>,
        client_by_server_win: HashMap<xcb::xcb_window_t, u32>,
        client_by_client_win: HashMap<xcb::xcb_window_t, u32>,

        xkb_ctx: *mut xkb::xkb_context,
        xkb_keymap: *mut xkb::xkb_keymap,
        xkb_state: *mut xkb::xkb_state,
        shift_idx: xkb::xkb_mod_index_t,
        lock_idx: xkb::xkb_mod_index_t,
        ctrl_idx: xkb::xkb_mod_index_t,
        mod1_idx: xkb::xkb_mod_index_t,
        mod2_idx: xkb::xkb_mod_index_t,
        mod3_idx: xkb::xkb_mod_index_t,
        mod4_idx: xkb::xkb_mod_index_t,
        mod5_idx: xkb::xkb_mod_index_t,

        core_min_keycode: u8,
        core_max_keycode: u8,
        core_syms_per_keycode: u8,
        core_keysyms: Vec<u32>,
    }

    pub struct XimServer {
        app: Rc<SebTypeApp>,
        event: *mut sd_event,
        popup_controller: Option<Rc<PopupController>>,
        protocol: Rc<XimProtocol>,
        state: RefCell<XimServerState>,
    }

    impl XimServer {
        pub fn new(
            app: Rc<SebTypeApp>,
            event: *mut sd_event,
            popup_controller: Option<Rc<PopupController>>,
        ) -> Rc<Self> {
            let protocol = XimProtocol::new(Rc::clone(&app), Weak::<Self>::new());
            let me = Rc::new(Self {
                app,
                event,
                popup_controller,
                protocol,
                state: RefCell::new(XimServerState {
                    started: false,
                    debug_registered: false,
                    conn: ptr::null_mut(),
                    screen: ptr::null_mut(),
                    server_win: xcb::XCB_NONE,
                    io_source: ptr::null_mut(),
                    drain_defer: ptr::null_mut(),
                    reconnect_timer: ptr::null_mut(),
                    reconnect_attempt: 0,
                    atom_xim_servers: xcb::XCB_ATOM_NONE,
                    atom_server: xcb::XCB_ATOM_NONE,
                    atom_locales: xcb::XCB_ATOM_NONE,
                    atom_transport: xcb::XCB_ATOM_NONE,
                    atom_targets: xcb::XCB_ATOM_NONE,
                    atom_xconnect: xcb::XCB_ATOM_NONE,
                    atom_protocol: xcb::XCB_ATOM_NONE,
                    atom_more_data: xcb::XCB_ATOM_NONE,
                    atom_net_wm_pid: xcb::XCB_ATOM_NONE,
                    atom_xkb_rules_names: xcb::XCB_ATOM_NONE,
                    outgoing_prop_atoms: [xcb::XCB_ATOM_NONE; ROTATING_PROP_ATOMS],
                    outgoing_prop_seq: 0,
                    next_client_id: 1,
                    clients_by_id: HashMap::new(),
                    client_by_server_win: HashMap::new(),
                    client_by_client_win: HashMap::new(),
                    xkb_ctx: ptr::null_mut(),
                    xkb_keymap: ptr::null_mut(),
                    xkb_state: ptr::null_mut(),
                    shift_idx: xkb::XKB_MOD_INVALID,
                    lock_idx: xkb::XKB_MOD_INVALID,
                    ctrl_idx: xkb::XKB_MOD_INVALID,
                    mod1_idx: xkb::XKB_MOD_INVALID,
                    mod2_idx: xkb::XKB_MOD_INVALID,
                    mod3_idx: xkb::XKB_MOD_INVALID,
                    mod4_idx: xkb::XKB_MOD_INVALID,
                    mod5_idx: xkb::XKB_MOD_INVALID,
                    core_min_keycode: 8,
                    core_max_keycode: 255,
                    core_syms_per_keycode: 0,
                    core_keysyms: Vec::new(),
                }),
            });
            let weak_sink: Weak<dyn XimTransportSink> = Rc::downgrade(&me) as Weak<dyn XimTransportSink>;
            me.protocol.set_sink(weak_sink);
            me
        }

        pub fn connected(&self) -> bool {
            let st = self.state.borrow();
            !st.conn.is_null() && st.server_win != xcb::XCB_NONE
        }

        pub fn reconnecting(&self) -> bool {
            let st = self.state.borrow();
            !st.reconnect_timer.is_null() && (st.conn.is_null() || st.server_win == xcb::XCB_NONE)
        }

        pub fn start(self: &Rc<Self>) -> bool {
            {
                let mut st = self.state.borrow_mut();
                if st.started {
                    return !st.conn.is_null() && st.server_win != xcb::XCB_NONE;
                }
                st.started = true;
            }

            let register_hooks = {
                let mut st = self.state.borrow_mut();
                if !st.debug_registered {
                    st.debug_registered = true;
                    true
                } else {
                    false
                }
            };
            if register_hooks {
                let proto_restart = Rc::downgrade(&self.protocol);
                self.app.add_restart_listener(Rc::new(move || {
                    if let Some(p) = proto_restart.upgrade() {
                        p.on_soft_restart();
                    }
                }));
                let weak_dbg = Rc::downgrade(self);
                self.app.add_debug_info_contributor(Rc::new(move |out: &mut String| {
                    if let Some(s) = weak_dbg.upgrade() {
                        let st_name = if s.app.options().headless {
                            "headless"
                        } else if s.connected() {
                            "active"
                        } else if s.reconnecting() {
                            "reconnecting"
                        } else {
                            "inactive"
                        };
                        let _ = writeln!(out, "xim_server={st_name}");
                        let _ = writeln!(out, "xim_clients={}", s.protocol.client_count());
                        let _ = writeln!(out, "xim_ims={}", s.protocol.im_count());
                        let _ = writeln!(out, "xim_ics={}", s.protocol.ic_count());
                    }
                }));
            }

            if self.event.is_null() || self.app.options().headless {
                return false;
            }
            let has_disp = std::env::var("DISPLAY").map(|v| !v.is_empty()).unwrap_or(false);
            if !has_disp {
                return false;
            }
            if self.connect_x11() {
                return true;
            }
            self.schedule_reconnect();
            false
        }

        pub fn stop(&self) {
            self.cancel_reconnect();
            self.protocol.clear_all();
            self.disconnect_x11(true);
            self.state.borrow_mut().started = false;
        }

        fn connect_x11(&self) -> bool {
            if !self.state.borrow().conn.is_null() {
                return true;
            }
            let mut screen_num: c_int = 0;
            let conn = unsafe { xcb::xcb_connect(ptr::null(), &mut screen_num) };
            if conn.is_null() || unsafe { xcb::xcb_connection_has_error(conn) != 0 } {
                if !conn.is_null() {
                    unsafe { xcb::xcb_disconnect(conn) };
                }
                return false;
            }
            let screen = unsafe {
                let setup = xcb::xcb_get_setup(conn);
                let mut iter = xcb::xcb_setup_roots_iterator(setup);
                for _ in 0..screen_num {
                    if iter.rem <= 0 {
                        break;
                    }
                    xcb::xcb_screen_next(&mut iter);
                }
                iter.data
            };
            if screen.is_null() {
                unsafe { xcb::xcb_disconnect(conn) };
                return false;
            }

            {
                let mut st = self.state.borrow_mut();
                st.conn = conn;
                st.screen = screen;
                st.outgoing_prop_atoms = [xcb::XCB_ATOM_NONE; ROTATING_PROP_ATOMS];
                st.outgoing_prop_seq = 0;
            }

            let atom_xim_servers = self.intern_atom(b"XIM_SERVERS");
            let atom_server = self.intern_atom(&SERVER_ATOM_NAME[..SERVER_ATOM_NAME.len() - 1]);
            let atom_locales = self.intern_atom(b"LOCALES");
            let atom_transport = self.intern_atom(b"TRANSPORT");
            let atom_targets = self.intern_atom(b"TARGETS");
            let atom_xconnect = self.intern_atom(b"_XIM_XCONNECT");
            let atom_protocol = self.intern_atom(b"_XIM_PROTOCOL");
            let atom_more_data = self.intern_atom(b"_XIM_MOREDATA");
            let atom_net_wm_pid = self.intern_atom(b"_NET_WM_PID");
            let atom_xkb_rules_names = self.intern_atom(b"_XKB_RULES_NAMES");

            let server_win = unsafe { xcb::xcb_generate_id(conn) };
            let root = unsafe { (*screen).root };
            let cw_vals: [u32; 1] = [1];
            let root_mask: [u32; 1] = [xcb::XCB_EVENT_MASK_PROPERTY_CHANGE];
            unsafe {
                xcb::xcb_create_window(
                    conn,
                    xcb::XCB_COPY_FROM_PARENT,
                    server_win,
                    root,
                    0,
                    0,
                    1,
                    1,
                    0,
                    xcb::XCB_WINDOW_CLASS_INPUT_OUTPUT,
                    xcb::XCB_COPY_FROM_PARENT as u32,
                    xcb::XCB_CW_OVERRIDE_REDIRECT,
                    cw_vals.as_ptr() as *const c_void,
                );
                xcb::xcb_change_window_attributes(
                    conn,
                    root,
                    xcb::XCB_CW_EVENT_MASK,
                    root_mask.as_ptr() as *const c_void,
                );
            }

            {
                let mut st = self.state.borrow_mut();
                st.atom_xim_servers = atom_xim_servers;
                st.atom_server = atom_server;
                st.atom_locales = atom_locales;
                st.atom_transport = atom_transport;
                st.atom_targets = atom_targets;
                st.atom_xconnect = atom_xconnect;
                st.atom_protocol = atom_protocol;
                st.atom_more_data = atom_more_data;
                st.atom_net_wm_pid = atom_net_wm_pid;
                st.atom_xkb_rules_names = atom_xkb_rules_names;
                st.server_win = server_win;
            }

            self.register_xim_servers();
            self.reload_keymap();
            unsafe { xcb::xcb_flush(conn) };

            let fd = unsafe { xcb::xcb_get_file_descriptor(conn) };
            let mut io_src = ptr::null_mut();
            let ok = fd >= 0
                && unsafe {
                    sd_event_add_io(
                        self.event,
                        &mut io_src,
                        fd,
                        libc_sys::EPOLLIN | libc_sys::EPOLLHUP | libc_sys::EPOLLERR,
                        Some(Self::on_xcb_io),
                        (self as *const Self) as *mut c_void,
                    ) >= 0
                };
            if !ok {
                self.disconnect_x11(true);
                return false;
            }

            {
                let mut st = self.state.borrow_mut();
                st.io_source = io_src;
                st.reconnect_attempt = 0;
            }
            self.cancel_reconnect();
            if let Some(pc) = &self.popup_controller {
                pc.reconnect_x11();
            }
            true
        }

        fn disconnect_x11(&self, unregister_servers: bool) {
            unsafe {
                let mut st = self.state.borrow_mut();
                systemd::unref_event_source(&mut st.drain_defer);
                systemd::unref_event_source(&mut st.io_source);
            }

            if unregister_servers {
                let alive = {
                    let st = self.state.borrow();
                    !st.conn.is_null() && unsafe { xcb::xcb_connection_has_error(st.conn) == 0 }
                };
                if alive {
                    self.unregister_xim_servers();
                }
            }

            let mut st = self.state.borrow_mut();
            if !st.conn.is_null() {
                let conn = st.conn;
                let conn_alive = unsafe { xcb::xcb_connection_has_error(conn) == 0 };
                if conn_alive {
                    for c in st.clients_by_id.values() {
                        if c.server_comm_win != xcb::XCB_NONE {
                            unsafe { xcb::xcb_destroy_window(conn, c.server_comm_win) };
                        }
                    }
                    if st.server_win != xcb::XCB_NONE {
                        if st.atom_server != xcb::XCB_ATOM_NONE {
                            unsafe {
                                let cookie = xcb::xcb_get_selection_owner(conn, st.atom_server);
                                let reply = xcb::xcb_get_selection_owner_reply(conn, cookie, ptr::null_mut());
                                if !reply.is_null() {
                                    if (*reply).owner == st.server_win {
                                        xcb::xcb_set_selection_owner(
                                            conn,
                                            xcb::XCB_NONE,
                                            st.atom_server,
                                            xcb::XCB_CURRENT_TIME,
                                        );
                                    }
                                    libc_sys::free(reply as *mut c_void);
                                }
                            }
                        }
                        unsafe { xcb::xcb_destroy_window(conn, st.server_win) };
                    }
                    unsafe { xcb::xcb_flush(conn) };
                }
                unsafe { xcb::xcb_disconnect(conn) };
                st.conn = ptr::null_mut();
            }

            st.screen = ptr::null_mut();
            st.server_win = xcb::XCB_NONE;
            st.clients_by_id.clear();
            st.client_by_server_win.clear();
            st.client_by_client_win.clear();
            st.outgoing_prop_atoms = [xcb::XCB_ATOM_NONE; ROTATING_PROP_ATOMS];
            st.outgoing_prop_seq = 0;
            st.core_keysyms.clear();
            st.core_syms_per_keycode = 0;
            drop(st);
            self.cleanup_xkb();
        }

        fn handle_disconnect(&self) {
            self.protocol.clear_all();
            self.disconnect_x11(false);
            if self.state.borrow().started && !self.app.options().headless {
                self.schedule_reconnect();
            }
        }

        fn schedule_reconnect(&self) {
            if self.event.is_null() || self.app.options().headless {
                return;
            }
            if !std::env::var("DISPLAY").map(|v| !v.is_empty()).unwrap_or(false) {
                return;
            }
            let delay_us = {
                let mut st = self.state.borrow_mut();
                let idx = st.reconnect_attempt.min(RECONNECT_BACKOFF_US.len() - 1);
                let d = RECONNECT_BACKOFF_US[idx];
                if st.reconnect_attempt + 1 < RECONNECT_BACKOFF_US.len() {
                    st.reconnect_attempt += 1;
                }
                d
            };
            let mut now_us: u64 = 0;
            unsafe {
                sd_event_now(self.event, libc_sys::CLOCK_MONOTONIC, &mut now_us);
            }
            let mut st = self.state.borrow_mut();
            if st.reconnect_timer.is_null() {
                let mut src = ptr::null_mut();
                unsafe {
                    sd_event_add_time(
                        self.event,
                        &mut src,
                        libc_sys::CLOCK_MONOTONIC,
                        now_us + delay_us,
                        100_000,
                        Some(Self::on_reconnect_timeout),
                        (self as *const Self) as *mut c_void,
                    );
                }
                st.reconnect_timer = src;
            } else {
                unsafe {
                    sd_event_source_set_time(st.reconnect_timer, now_us + delay_us);
                    sd_event_source_set_enabled(st.reconnect_timer, SD_EVENT_ONESHOT);
                }
            }
        }

        fn cancel_reconnect(&self) {
            unsafe {
                systemd::unref_event_source(&mut self.state.borrow_mut().reconnect_timer);
            }
        }

        fn intern_atom(&self, name: &[u8]) -> xcb::xcb_atom_t {
            let conn = self.state.borrow().conn;
            if conn.is_null() || name.is_empty() {
                return xcb::XCB_ATOM_NONE;
            }
            let atom = unsafe {
                let cookie = xcb::xcb_intern_atom(conn, 0, name.len() as u16, name.as_ptr() as *const c_char);
                let reply = xcb::xcb_intern_atom_reply(conn, cookie, ptr::null_mut());
                if reply.is_null() {
                    return xcb::XCB_ATOM_NONE;
                }
                let a = (*reply).atom;
                libc_sys::free(reply as *mut c_void);
                a
            };
            self.schedule_drain_queued_events();
            atom
        }

        fn register_xim_servers(&self) {
            let (conn, screen, server_win, atom_server, atom_xim_servers) = {
                let st = self.state.borrow();
                (st.conn, st.screen, st.server_win, st.atom_server, st.atom_xim_servers)
            };
            if conn.is_null()
                || screen.is_null()
                || server_win == xcb::XCB_NONE
                || atom_server == xcb::XCB_ATOM_NONE
                || atom_xim_servers == xcb::XCB_ATOM_NONE
            {
                return;
            }
            let root = unsafe { (*screen).root };
            unsafe {
                xcb::xcb_set_selection_owner(conn, server_win, atom_server, xcb::XCB_CURRENT_TIME);
            }
            let mut servers: Vec<xcb::xcb_atom_t> = Vec::new();
            let got_reply = unsafe {
                let cookie = xcb::xcb_get_property(conn, 0, root, atom_xim_servers, xcb::XCB_ATOM_ATOM, 0, 1024);
                let reply = xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut());
                if !reply.is_null() {
                    if (*reply).type_ == xcb::XCB_ATOM_ATOM && (*reply).format == 32 {
                        let count = (xcb::xcb_get_property_value_length(reply) / 4) as usize;
                        let ptr = xcb::xcb_get_property_value(reply) as *const xcb::xcb_atom_t;
                        for i in 0..count {
                            let a = *ptr.add(i);
                            if a != xcb::XCB_ATOM_NONE && a != atom_server {
                                servers.push(a);
                            }
                        }
                    }
                    libc_sys::free(reply as *mut c_void);
                    true
                } else {
                    false
                }
            };
            if got_reply {
                self.schedule_drain_queued_events();
            }
            servers.push(atom_server);
            unsafe {
                xcb::xcb_change_property(
                    conn,
                    xcb::XCB_PROP_MODE_REPLACE,
                    root,
                    atom_xim_servers,
                    xcb::XCB_ATOM_ATOM,
                    32,
                    servers.len() as u32,
                    servers.as_ptr() as *const c_void,
                );
            }
        }

        fn unregister_xim_servers(&self) {
            let (conn, screen, atom_server, atom_xim_servers) = {
                let st = self.state.borrow();
                (st.conn, st.screen, st.atom_server, st.atom_xim_servers)
            };
            if conn.is_null()
                || screen.is_null()
                || atom_server == xcb::XCB_ATOM_NONE
                || atom_xim_servers == xcb::XCB_ATOM_NONE
            {
                return;
            }
            let root = unsafe { (*screen).root };
            let mut remaining: Vec<xcb::xcb_atom_t> = Vec::new();
            let mut found = false;
            unsafe {
                let cookie = xcb::xcb_get_property(conn, 0, root, atom_xim_servers, xcb::XCB_ATOM_ATOM, 0, 1024);
                let reply = xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut());
                if !reply.is_null() {
                    if (*reply).type_ == xcb::XCB_ATOM_ATOM && (*reply).format == 32 {
                        let count = (xcb::xcb_get_property_value_length(reply) / 4) as usize;
                        let ptr = xcb::xcb_get_property_value(reply) as *const xcb::xcb_atom_t;
                        for i in 0..count {
                            let a = *ptr.add(i);
                            if a == atom_server {
                                found = true;
                            } else if a != xcb::XCB_ATOM_NONE {
                                remaining.push(a);
                            }
                        }
                    }
                    libc_sys::free(reply as *mut c_void);
                }
            }
            if !found {
                return;
            }
            unsafe {
                if remaining.is_empty() {
                    xcb::xcb_delete_property(conn, root, atom_xim_servers);
                } else {
                    xcb::xcb_change_property(
                        conn,
                        xcb::XCB_PROP_MODE_REPLACE,
                        root,
                        atom_xim_servers,
                        xcb::XCB_ATOM_ATOM,
                        32,
                        remaining.len() as u32,
                        remaining.as_ptr() as *const c_void,
                    );
                }
            }
        }

        fn cleanup_xkb(&self) {
            let mut st = self.state.borrow_mut();
            unsafe {
                if !st.xkb_state.is_null() {
                    xkb::xkb_state_unref(st.xkb_state);
                    st.xkb_state = ptr::null_mut();
                }
                if !st.xkb_keymap.is_null() {
                    xkb::xkb_keymap_unref(st.xkb_keymap);
                    st.xkb_keymap = ptr::null_mut();
                }
                if !st.xkb_ctx.is_null() {
                    xkb::xkb_context_unref(st.xkb_ctx);
                    st.xkb_ctx = ptr::null_mut();
                }
            }
            st.shift_idx = xkb::XKB_MOD_INVALID;
            st.lock_idx = xkb::XKB_MOD_INVALID;
            st.ctrl_idx = xkb::XKB_MOD_INVALID;
            st.mod1_idx = xkb::XKB_MOD_INVALID;
            st.mod2_idx = xkb::XKB_MOD_INVALID;
            st.mod3_idx = xkb::XKB_MOD_INVALID;
            st.mod4_idx = xkb::XKB_MOD_INVALID;
            st.mod5_idx = xkb::XKB_MOD_INVALID;
        }

        fn reload_keymap(&self) {
            let (conn, screen, atom_xkb_rules) = {
                let st = self.state.borrow();
                (st.conn, st.screen, st.atom_xkb_rules_names)
            };
            if conn.is_null() || screen.is_null() {
                return;
            }

            let km_data = unsafe {
                let setup = xcb::xcb_get_setup(conn);
                let min_kc = (*setup).min_keycode;
                let max_kc = (*setup).max_keycode;
                let count = max_kc.wrapping_sub(min_kc).wrapping_add(1);
                let cookie = xcb::xcb_get_keyboard_mapping(conn, min_kc, count);
                let reply = xcb::xcb_get_keyboard_mapping_reply(conn, cookie, ptr::null_mut());
                if !reply.is_null() {
                    let spk = (*reply).keysyms_per_keycode;
                    let n = xcb::xcb_get_keyboard_mapping_keysyms_length(reply) as usize;
                    let ptr = xcb::xcb_get_keyboard_mapping_keysyms(reply);
                    let syms = if n > 0 && !ptr.is_null() {
                        std::slice::from_raw_parts(ptr, n).to_vec()
                    } else {
                        Vec::new()
                    };
                    libc_sys::free(reply as *mut c_void);
                    Some((min_kc, max_kc, spk, syms))
                } else {
                    None
                }
            };
            if let Some((min_kc, max_kc, spk, syms)) = km_data {
                {
                    let mut st = self.state.borrow_mut();
                    st.core_min_keycode = min_kc;
                    st.core_max_keycode = max_kc;
                    st.core_syms_per_keycode = spk;
                    st.core_keysyms = syms;
                }
                self.schedule_drain_queued_events();
            }

            let xkb_ctx = {
                let mut st = self.state.borrow_mut();
                if st.xkb_ctx.is_null() {
                    st.xkb_ctx = unsafe { xkb::xkb_context_new(xkb::XKB_CONTEXT_NO_FLAGS) };
                }
                st.xkb_ctx
            };
            if xkb_ctx.is_null() {
                return;
            }

            let parsed = if atom_xkb_rules != xcb::XCB_ATOM_NONE {
                let root = unsafe { (*screen).root };
                let raw = self.read_window_string_property(root, atom_xkb_rules, xcb::XCB_ATOM_STRING);
                if !raw.is_empty() {
                    xim::parse_xkb_rules_names(&raw)
                } else {
                    xim::XkbRuleNamesData::default()
                }
            } else {
                xim::XkbRuleNamesData::default()
            };

            let c_rules = (!parsed.rules.is_empty()).then(|| CString::new(parsed.rules).unwrap_or_default());
            let c_model = (!parsed.model.is_empty()).then(|| CString::new(parsed.model).unwrap_or_default());
            let c_layout = (!parsed.layout.is_empty()).then(|| CString::new(parsed.layout).unwrap_or_default());
            let c_variant = (!parsed.variant.is_empty()).then(|| CString::new(parsed.variant).unwrap_or_default());
            let c_options = (!parsed.options.is_empty()).then(|| CString::new(parsed.options).unwrap_or_default());

            let names = xkb::xkb_rule_names {
                rules: c_rules.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                model: c_model.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                layout: c_layout.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                variant: c_variant.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                options: c_options.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            };

            let mut km = unsafe { xkb::xkb_keymap_new_from_names(xkb_ctx, &names, xkb::XKB_KEYMAP_COMPILE_NO_FLAGS) };
            if km.is_null() {
                let defaults = xkb::xkb_rule_names {
                    rules: ptr::null(),
                    model: ptr::null(),
                    layout: ptr::null(),
                    variant: ptr::null(),
                    options: ptr::null(),
                };
                km = unsafe { xkb::xkb_keymap_new_from_names(xkb_ctx, &defaults, xkb::XKB_KEYMAP_COMPILE_NO_FLAGS) };
            }
            if km.is_null() {
                return;
            }
            let st_xkb = unsafe { xkb::xkb_state_new(km) };
            if st_xkb.is_null() {
                unsafe { xkb::xkb_keymap_unref(km) };
                return;
            }

            let mut st = self.state.borrow_mut();
            unsafe {
                if !st.xkb_state.is_null() {
                    xkb::xkb_state_unref(st.xkb_state);
                }
                if !st.xkb_keymap.is_null() {
                    xkb::xkb_keymap_unref(st.xkb_keymap);
                }
            }
            st.xkb_keymap = km;
            st.xkb_state = st_xkb;
            unsafe {
                st.shift_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_SHIFT.as_ptr() as *const c_char);
                st.lock_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_CAPS.as_ptr() as *const c_char);
                st.ctrl_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_CTRL.as_ptr() as *const c_char);
                st.mod1_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_ALT.as_ptr() as *const c_char);
                st.mod2_idx = xkb::xkb_keymap_mod_get_index(km, b"Mod2\0".as_ptr() as *const c_char);
                st.mod3_idx = xkb::xkb_keymap_mod_get_index(km, b"Mod3\0".as_ptr() as *const c_char);
                st.mod4_idx = xkb::xkb_keymap_mod_get_index(km, xkb::XKB_MOD_NAME_LOGO.as_ptr() as *const c_char);
                st.mod5_idx = xkb::xkb_keymap_mod_get_index(km, b"Mod5\0".as_ptr() as *const c_char);
            }
        }

        fn next_outgoing_prop_atom(&self) -> xcb::xcb_atom_t {
            let (slot, existing) = {
                let mut st = self.state.borrow_mut();
                let s = st.outgoing_prop_seq % ROTATING_PROP_ATOMS;
                st.outgoing_prop_seq = st.outgoing_prop_seq.wrapping_add(1);
                (s, st.outgoing_prop_atoms[s])
            };
            if existing != xcb::XCB_ATOM_NONE {
                return existing;
            }
            let name = format!("_SEBTYPE_XIM_{slot}");
            let atom = self.intern_atom(name.as_bytes());
            self.state.borrow_mut().outgoing_prop_atoms[slot] = atom;
            atom
        }

        fn destroy_client_conn(&self, client_id: u32) {
            let (conn, server_comm) = {
                let mut st = self.state.borrow_mut();
                let Some(cc) = st.clients_by_id.remove(&client_id) else {
                    return;
                };
                st.client_by_server_win.remove(&cc.server_comm_win);
                st.client_by_client_win.remove(&cc.client_comm_win);
                (st.conn, cc.server_comm_win)
            };
            if !conn.is_null() && server_comm != xcb::XCB_NONE {
                unsafe {
                    if xcb::xcb_connection_has_error(conn) == 0 {
                        xcb::xcb_destroy_window(conn, server_comm);
                        xcb::xcb_flush(conn);
                    }
                }
            }
        }

        fn read_window_string_property(
            &self,
            win: xcb::xcb_window_t,
            prop: xcb::xcb_atom_t,
            ty: xcb::xcb_atom_t,
        ) -> String {
            let conn = self.state.borrow().conn;
            if conn.is_null() || win == xcb::XCB_NONE || prop == xcb::XCB_ATOM_NONE {
                return String::new();
            }
            let out = unsafe {
                let cookie = xcb::xcb_get_property(conn, 0, win, prop, ty, 0, 1024);
                let reply = xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut());
                if reply.is_null() {
                    return String::new();
                }
                let mut s = String::new();
                if (*reply).format == 8 {
                    let len = xcb::xcb_get_property_value_length(reply);
                    if len > 0 {
                        let ptr = xcb::xcb_get_property_value(reply) as *const u8;
                        let slice = std::slice::from_raw_parts(ptr, len as usize);
                        s = String::from_utf8_lossy(slice).into_owned();
                    }
                }
                libc_sys::free(reply as *mut c_void);
                s
            };
            self.schedule_drain_queued_events();
            out
        }

        fn read_window_card32_property(&self, win: xcb::xcb_window_t, prop: xcb::xcb_atom_t) -> u32 {
            let conn = self.state.borrow().conn;
            if conn.is_null() || win == xcb::XCB_NONE || prop == xcb::XCB_ATOM_NONE {
                return 0;
            }
            let val = unsafe {
                let cookie = xcb::xcb_get_property(conn, 0, win, prop, xcb::XCB_ATOM_CARDINAL, 0, 1);
                let reply = xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut());
                if reply.is_null() {
                    return 0;
                }
                let mut v = 0u32;
                if (*reply).format == 32 && xcb::xcb_get_property_value_length(reply) >= 4 {
                    ptr::copy_nonoverlapping(
                        xcb::xcb_get_property_value(reply) as *const u8,
                        (&mut v as *mut u32) as *mut u8,
                        4,
                    );
                }
                libc_sys::free(reply as *mut c_void);
                v
            };
            self.schedule_drain_queued_events();
            val
        }

        fn dispatch_event(&self, ev: *mut xcb::xcb_generic_event_t) {
            let ty = unsafe { (*ev).response_type & !0x80 };
            match ty {
                xcb::XCB_SELECTION_REQUEST => {
                    self.handle_selection_request(unsafe { &*(ev as *const xcb::xcb_selection_request_event_t) });
                }
                xcb::XCB_CLIENT_MESSAGE => {
                    self.handle_client_message(unsafe { &*(ev as *const xcb::xcb_client_message_event_t) });
                }
                xcb::XCB_DESTROY_NOTIFY => {
                    self.handle_destroy_notify(unsafe { &*(ev as *const xcb::xcb_destroy_notify_event_t) });
                }
                xcb::XCB_MAPPING_NOTIFY => {
                    let mn = unsafe { &*(ev as *const xcb::xcb_mapping_notify_event_t) };
                    if mn.request == xcb::XCB_MAPPING_KEYBOARD || mn.request == xcb::XCB_MAPPING_MODIFIER {
                        self.reload_keymap();
                    }
                }
                xcb::XCB_PROPERTY_NOTIFY => {
                    let pn = unsafe { &*(ev as *const xcb::xcb_property_notify_event_t) };
                    let (root, atom_xkb) = {
                        let st = self.state.borrow();
                        let r = if st.screen.is_null() { 0 } else { unsafe { (*st.screen).root } };
                        (r, st.atom_xkb_rules_names)
                    };
                    if root != 0 && pn.window == root && atom_xkb != xcb::XCB_ATOM_NONE && pn.atom == atom_xkb {
                        self.reload_keymap();
                    }
                }
                _ => {}
            }
        }

        fn handle_selection_request(&self, req: &xcb::xcb_selection_request_event_t) {
            let (conn, atom_server, atom_locales, atom_transport, atom_targets) = {
                let st = self.state.borrow();
                (st.conn, st.atom_server, st.atom_locales, st.atom_transport, st.atom_targets)
            };
            if conn.is_null() || req.selection != atom_server {
                return;
            }
            let mut prop = if req.property != xcb::XCB_ATOM_NONE {
                req.property
            } else {
                req.target
            };
            if req.target == atom_locales {
                let reply = xim::build_locales_reply("");
                unsafe {
                    xcb::xcb_change_property(
                        conn,
                        xcb::XCB_PROP_MODE_REPLACE,
                        req.requestor,
                        prop,
                        req.target,
                        8,
                        reply.len() as u32,
                        reply.as_ptr() as *const c_void,
                    );
                }
            } else if req.target == atom_transport {
                let transport = b"@transport=X/";
                unsafe {
                    xcb::xcb_change_property(
                        conn,
                        xcb::XCB_PROP_MODE_REPLACE,
                        req.requestor,
                        prop,
                        req.target,
                        8,
                        transport.len() as u32,
                        transport.as_ptr() as *const c_void,
                    );
                }
            } else if req.target == atom_targets {
                let targets = [atom_targets, atom_locales, atom_transport];
                unsafe {
                    xcb::xcb_change_property(
                        conn,
                        xcb::XCB_PROP_MODE_REPLACE,
                        req.requestor,
                        prop,
                        xcb::XCB_ATOM_ATOM,
                        32,
                        3,
                        targets.as_ptr() as *const c_void,
                    );
                }
            } else {
                prop = xcb::XCB_ATOM_NONE;
            }

            let notify = xcb::xcb_selection_notify_event_t {
                response_type: xcb::XCB_SELECTION_NOTIFY,
                pad0: 0,
                sequence: 0,
                time: req.time,
                requestor: req.requestor,
                selection: req.selection,
                target: req.target,
                property: prop,
            };
            unsafe {
                let mut raw = [0u8; 32];
                ptr::copy_nonoverlapping(
                    (&notify as *const xcb::xcb_selection_notify_event_t) as *const u8,
                    raw.as_mut_ptr(),
                    std::mem::size_of::<xcb::xcb_selection_notify_event_t>(),
                );
                xcb::xcb_send_event(
                    conn,
                    0,
                    req.requestor,
                    xcb::XCB_EVENT_MASK_NO_EVENT,
                    raw.as_ptr() as *const c_char,
                );
                xcb::xcb_flush(conn);
            }
        }

        fn handle_client_message(&self, cm: &xcb::xcb_client_message_event_t) {
            let (conn, atom_xconnect, atom_protocol, atom_more_data) = {
                let st = self.state.borrow();
                (st.conn, st.atom_xconnect, st.atom_protocol, st.atom_more_data)
            };
            if conn.is_null() {
                return;
            }
            if cm.type_ == atom_xconnect {
                self.handle_xconnect(cm);
            } else if cm.type_ == atom_protocol {
                self.handle_protocol_message(cm, false);
            } else if cm.type_ == atom_more_data {
                self.handle_protocol_message(cm, true);
            }
        }

        fn handle_xconnect(&self, cm: &xcb::xcb_client_message_event_t) {
            if cm.format != 32 {
                return;
            }
            let (conn, screen, atom_xconnect) = {
                let st = self.state.borrow();
                (st.conn, st.screen, st.atom_xconnect)
            };
            if conn.is_null() || screen.is_null() {
                return;
            }
            let data32 = unsafe { cm.data.data32 };
            let client_comm_win = data32[0];
            if client_comm_win == xcb::XCB_NONE {
                return;
            }

            let old_id = self.state.borrow().client_by_client_win.get(&client_comm_win).copied();
            if let Some(old_id) = old_id {
                self.protocol.remove_client(old_id);
                self.destroy_client_conn(old_id);
            }

            let server_comm_win = unsafe { xcb::xcb_generate_id(conn) };
            let root = unsafe { (*screen).root };
            let cw_vals: [u32; 1] = [1];
            let client_mask: [u32; 1] = [xcb::XCB_EVENT_MASK_STRUCTURE_NOTIFY];
            unsafe {
                xcb::xcb_create_window(
                    conn,
                    xcb::XCB_COPY_FROM_PARENT,
                    server_comm_win,
                    root,
                    0,
                    0,
                    1,
                    1,
                    0,
                    xcb::XCB_WINDOW_CLASS_INPUT_OUTPUT,
                    xcb::XCB_COPY_FROM_PARENT as u32,
                    xcb::XCB_CW_OVERRIDE_REDIRECT,
                    cw_vals.as_ptr() as *const c_void,
                );
                xcb::xcb_change_window_attributes(
                    conn,
                    client_comm_win,
                    xcb::XCB_CW_EVENT_MASK,
                    client_mask.as_ptr() as *const c_void,
                );
            }

            let cid = {
                let mut st = self.state.borrow_mut();
                let mut cid = st.next_client_id;
                st.next_client_id = st.next_client_id.wrapping_add(1);
                if cid == 0 {
                    cid = st.next_client_id;
                    st.next_client_id = st.next_client_id.wrapping_add(1);
                }
                st.clients_by_id.insert(
                    cid,
                    ClientConn {
                        _client_id: cid,
                        client_comm_win,
                        server_comm_win,
                        rx_buffer: Vec::new(),
                        discard_until_final_chunk: false,
                    },
                );
                st.client_by_server_win.insert(server_comm_win, cid);
                st.client_by_client_win.insert(client_comm_win, cid);
                cid
            };
            self.protocol.add_client(cid);

            let client_major = data32[1];
            let client_minor = data32[2];
            let reply_minor = if client_major == 0 && client_minor >= 2 { 2 } else { 0 };
            let reply = xcb::xcb_client_message_event_t {
                response_type: xcb::XCB_CLIENT_MESSAGE,
                format: 32,
                sequence: 0,
                window: client_comm_win,
                type_: atom_xconnect,
                data: xcb::xcb_client_message_data_t {
                    data32: [server_comm_win, 0, reply_minor, 0, 0],
                },
            };
            unsafe {
                xcb::xcb_send_event(
                    conn,
                    0,
                    client_comm_win,
                    xcb::XCB_EVENT_MASK_NO_EVENT,
                    (&reply as *const xcb::xcb_client_message_event_t) as *const c_char,
                );
                xcb::xcb_flush(conn);
            }
        }

        fn handle_protocol_message(&self, cm: &xcb::xcb_client_message_event_t, more_data: bool) {
            let (cid, conn) = {
                let st = self.state.borrow();
                let Some(&cid) = st.client_by_server_win.get(&cm.window) else {
                    return;
                };
                (cid, st.conn)
            };

            let mut need_drain = false;
            if cm.format == 8 {
                let data8 = unsafe { cm.data.data8 };
                let mut st = self.state.borrow_mut();
                let Some(cc) = st.clients_by_id.get_mut(&cid) else {
                    return;
                };
                if !cc.discard_until_final_chunk {
                    if cc.rx_buffer.len() + 20 > xim::MAX_PACKET_BYTES {
                        cc.rx_buffer.clear();
                        cc.discard_until_final_chunk = true;
                    } else {
                        cc.rx_buffer.extend_from_slice(&data8);
                    }
                }
            } else if cm.format == 32 {
                let data32 = unsafe { cm.data.data32 };
                let byte_len = data32[0] as usize;
                let prop_atom = data32[1];
                let (discard, rx_len) = {
                    let st = self.state.borrow();
                    let Some(cc) = st.clients_by_id.get(&cid) else {
                        return;
                    };
                    (cc.discard_until_final_chunk, cc.rx_buffer.len())
                };
                if prop_atom == xcb::XCB_ATOM_NONE {
                    if let Some(cc) = self.state.borrow_mut().clients_by_id.get_mut(&cid) {
                        cc.rx_buffer.clear();
                        cc.discard_until_final_chunk = true;
                    }
                } else if discard
                    || byte_len == 0
                    || byte_len > xim::MAX_PACKET_BYTES
                    || rx_len + byte_len > xim::MAX_PACKET_BYTES
                {
                    unsafe { xcb::xcb_delete_property(conn, cm.window, prop_atom) };
                    if let Some(cc) = self.state.borrow_mut().clients_by_id.get_mut(&cid) {
                        cc.rx_buffer.clear();
                        cc.discard_until_final_chunk = true;
                    }
                } else {
                    const CHUNK_LONGS: u32 = 16384;
                    let mut long_offset: u32 = 0;
                    let mut failed = false;
                    let mut acc: Vec<u8> = Vec::with_capacity(byte_len);
                    loop {
                        let reply = unsafe {
                            let cookie = xcb::xcb_get_property(
                                conn,
                                0,
                                cm.window,
                                prop_atom,
                                xcb::XCB_ATOM_ANY,
                                long_offset,
                                CHUNK_LONGS,
                            );
                            xcb::xcb_get_property_reply(conn, cookie, ptr::null_mut())
                        };
                        if reply.is_null() {
                            failed = true;
                            break;
                        }
                        let (prop_bytes, bytes_after) = unsafe {
                            let pb = xcb::xcb_get_property_value_length(reply);
                            let ba = (*reply).bytes_after;
                            if pb > 0 {
                                let n = pb as usize;
                                if rx_len + acc.len() + n > xim::MAX_PACKET_BYTES {
                                    failed = true;
                                } else {
                                    let p = xcb::xcb_get_property_value(reply) as *const u8;
                                    acc.extend_from_slice(std::slice::from_raw_parts(p, n));
                                    long_offset += ((n + 3) / 4) as u32;
                                }
                            }
                            libc_sys::free(reply as *mut c_void);
                            (pb, ba)
                        };
                        if failed || bytes_after == 0 || prop_bytes <= 0 {
                            break;
                        }
                    }
                    unsafe { xcb::xcb_delete_property(conn, cm.window, prop_atom) };
                    need_drain = true;
                    if let Some(cc) = self.state.borrow_mut().clients_by_id.get_mut(&cid) {
                        if failed {
                            cc.rx_buffer.clear();
                            cc.discard_until_final_chunk = true;
                        } else {
                            cc.rx_buffer.extend_from_slice(&acc);
                        }
                    }
                }
            } else {
                return;
            }

            if need_drain {
                self.schedule_drain_queued_events();
            }

            if !more_data {
                let packet_opt = {
                    let mut st = self.state.borrow_mut();
                    let Some(cc) = st.clients_by_id.get_mut(&cid) else {
                        return;
                    };
                    if cc.discard_until_final_chunk {
                        cc.discard_until_final_chunk = false;
                        cc.rx_buffer.clear();
                        None
                    } else {
                        Some(std::mem::take(&mut cc.rx_buffer))
                    }
                };
                if let Some(packet) = packet_opt {
                    self.protocol.handle_packet(cid, &packet);
                }
            }
        }

        fn handle_destroy_notify(&self, dn: &xcb::xcb_destroy_notify_event_t) {
            let cid = self.state.borrow().client_by_client_win.get(&dn.window).copied();
            if let Some(cid) = cid {
                self.protocol.remove_client(cid);
                self.destroy_client_conn(cid);
            }
        }

        fn schedule_drain_queued_events(&self) {
            let mut st = self.state.borrow_mut();
            if self.event.is_null() || st.conn.is_null() {
                return;
            }
            if st.drain_defer.is_null() {
                let mut src = ptr::null_mut();
                unsafe {
                    sd_event_add_defer(
                        self.event,
                        &mut src,
                        Some(Self::on_drain_defer),
                        (self as *const Self) as *mut c_void,
                    );
                }
                st.drain_defer = src;
            } else {
                unsafe {
                    sd_event_source_set_enabled(st.drain_defer, SD_EVENT_ONESHOT);
                }
            }
        }

        fn drain_queued_events(&self) {
            loop {
                let conn = self.state.borrow().conn;
                if conn.is_null() {
                    break;
                }
                let ev = unsafe { xcb::xcb_poll_for_queued_event(conn) };
                if ev.is_null() {
                    break;
                }
                self.dispatch_event(ev);
                unsafe { libc_sys::free(ev as *mut c_void) };
            }
        }

        fn handle_xcb_events(&self) {
            loop {
                let conn = self.state.borrow().conn;
                if conn.is_null() {
                    break;
                }
                let ev = unsafe { xcb::xcb_poll_for_event(conn) };
                if ev.is_null() {
                    break;
                }
                self.dispatch_event(ev);
                unsafe { libc_sys::free(ev as *mut c_void) };
            }
            let conn = self.state.borrow().conn;
            if !conn.is_null() && unsafe { xcb::xcb_connection_has_error(conn) != 0 } {
                self.handle_disconnect();
            }
        }

        unsafe extern "C" fn on_xcb_io(
            _: *mut sd_event_source,
            _: c_int,
            revents: u32,
            userdata: *mut c_void,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            if (revents & (libc_sys::EPOLLHUP | libc_sys::EPOLLERR)) != 0 {
                this.handle_disconnect();
                return 0;
            }
            this.handle_xcb_events();
            0
        }

        unsafe extern "C" fn on_drain_defer(_: *mut sd_event_source, userdata: *mut c_void) -> c_int {
            let this = &*(userdata as *const Self);
            this.drain_queued_events();
            let conn = this.state.borrow().conn;
            if !conn.is_null() && xcb::xcb_connection_has_error(conn) != 0 {
                this.handle_disconnect();
            }
            0
        }

        unsafe extern "C" fn on_reconnect_timeout(
            _: *mut sd_event_source,
            _: u64,
            userdata: *mut c_void,
        ) -> c_int {
            let this = &*(userdata as *const Self);
            if !this.state.borrow().started || this.connected() {
                return 0;
            }
            if !this.connect_x11() {
                this.schedule_reconnect();
            }
            0
        }
    }

    impl XimTransportSink for XimServer {
        fn send_packet(&self, client_id: u32, packet: &[u8]) {
            if packet.is_empty() {
                return;
            }
            let (conn, dst_win, atom_protocol) = {
                let st = self.state.borrow();
                if st.conn.is_null() {
                    return;
                }
                let Some(cc) = st.clients_by_id.get(&client_id) else {
                    return;
                };
                if cc.client_comm_win == xcb::XCB_NONE {
                    return;
                }
                (st.conn, cc.client_comm_win, st.atom_protocol)
            };

            if packet.len() <= 20 {
                let mut data8 = [0u8; 20];
                data8[..packet.len()].copy_from_slice(packet);
                let cm = xcb::xcb_client_message_event_t {
                    response_type: xcb::XCB_CLIENT_MESSAGE,
                    format: 8,
                    sequence: 0,
                    window: dst_win,
                    type_: atom_protocol,
                    data: xcb::xcb_client_message_data_t { data8 },
                };
                unsafe {
                    xcb::xcb_send_event(
                        conn,
                        0,
                        dst_win,
                        xcb::XCB_EVENT_MASK_NO_EVENT,
                        (&cm as *const xcb::xcb_client_message_event_t) as *const c_char,
                    );
                }
            } else {
                let prop_atom = self.next_outgoing_prop_atom();
                if prop_atom == xcb::XCB_ATOM_NONE {
                    return;
                }
                let cm = xcb::xcb_client_message_event_t {
                    response_type: xcb::XCB_CLIENT_MESSAGE,
                    format: 32,
                    sequence: 0,
                    window: dst_win,
                    type_: atom_protocol,
                    data: xcb::xcb_client_message_data_t {
                        data32: [packet.len() as u32, prop_atom, 0, 0, 0],
                    },
                };
                unsafe {
                    xcb::xcb_change_property(
                        conn,
                        xcb::XCB_PROP_MODE_REPLACE,
                        dst_win,
                        prop_atom,
                        xcb::XCB_ATOM_STRING,
                        8,
                        packet.len() as u32,
                        packet.as_ptr() as *const c_void,
                    );
                    xcb::xcb_send_event(
                        conn,
                        0,
                        dst_win,
                        xcb::XCB_EVENT_MASK_NO_EVENT,
                        (&cm as *const xcb::xcb_client_message_event_t) as *const c_char,
                    );
                }
            }
            unsafe { xcb::xcb_flush(conn) };
        }

        fn close_client(&self, client_id: u32) {
            self.destroy_client_conn(client_id);
        }

        fn resolve_client_app(&self, client_window: u32, focus_window: u32) -> String {
            let (conn, screen, atom_pid) = {
                let st = self.state.borrow();
                (st.conn, st.screen, st.atom_net_wm_pid)
            };
            if conn.is_null() || screen.is_null() {
                return String::new();
            }
            let root = unsafe { (*screen).root };
            let mut cur = if client_window != 0 { client_window } else { focus_window };
            if cur == xcb::XCB_NONE {
                return String::new();
            }
            let mut found_pid = 0u32;
            for _ in 0..16 {
                if cur == xcb::XCB_NONE || cur == root {
                    break;
                }
                let raw_class = self.read_window_string_property(cur, xcb::XCB_ATOM_WM_CLASS, xcb::XCB_ATOM_STRING);
                if !raw_class.is_empty() {
                    let parsed = xim::parse_wm_class(&raw_class);
                    if !parsed.is_empty() {
                        return parsed;
                    }
                }
                if found_pid == 0 && atom_pid != xcb::XCB_ATOM_NONE {
                    found_pid = self.read_window_card32_property(cur, atom_pid);
                }
                let parent = unsafe {
                    let cookie = xcb::xcb_query_tree(conn, cur);
                    let reply = xcb::xcb_query_tree_reply(conn, cookie, ptr::null_mut());
                    if reply.is_null() {
                        break;
                    }
                    let p = (*reply).parent;
                    libc_sys::free(reply as *mut c_void);
                    p
                };
                self.schedule_drain_queued_events();
                if parent == cur {
                    break;
                }
                cur = parent;
            }
            if found_pid != 0 {
                return read_proc_comm(found_pid);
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
            let (conn, screen) = {
                let st = self.state.borrow();
                (st.conn, st.screen)
            };
            if conn.is_null() || screen.is_null() || target_window == 0 {
                return CaretRect::default();
            }
            if !has_spot && for_notice {
                return CaretRect::default();
            }
            let root = unsafe { (*screen).root };
            let src_x = if has_spot { spot_x } else { 0 };
            let src_y = if has_spot { spot_y } else { 0 };
            let res = unsafe {
                let cookie = xcb::xcb_translate_coordinates(conn, target_window, root, src_x, src_y);
                let reply = xcb::xcb_translate_coordinates_reply(conn, cookie, ptr::null_mut());
                if reply.is_null() {
                    None
                } else {
                    let coords = ((*reply).dst_x as i32, (*reply).dst_y as i32);
                    libc_sys::free(reply as *mut c_void);
                    Some(coords)
                }
            };
            self.schedule_drain_queued_events();
            match res {
                Some((rx, ry)) => CaretRect {
                    x: rx,
                    y: ry,
                    w: 0,
                    h: 0,
                    valid: true,
                },
                None => CaretRect::default(),
            }
        }

        fn translate_keycode(&self, keycode: u8, state: u16) -> u32 {
            let st = self.state.borrow();
            let core_sym = xim::lookup_core_keysym(
                &st.core_keysyms,
                st.core_min_keycode,
                st.core_max_keycode,
                st.core_syms_per_keycode,
                keycode,
                state,
            );
            if core_sym != xkb::XKB_KEY_NO_SYMBOL {
                return core_sym;
            }
            if !st.xkb_state.is_null() && !st.xkb_keymap.is_null() {
                let mod_bit = |idx: xkb::xkb_mod_index_t| -> u32 {
                    if idx != xkb::XKB_MOD_INVALID && idx < 32 {
                        1u32 << idx
                    } else {
                        0
                    }
                };
                let mut depressed = 0u32;
                let mut locked = 0u32;
                if (state & 0x0001) != 0 { depressed |= mod_bit(st.shift_idx); }
                if (state & 0x0002) != 0 { locked |= mod_bit(st.lock_idx); }
                if (state & 0x0004) != 0 { depressed |= mod_bit(st.ctrl_idx); }
                if (state & 0x0008) != 0 { depressed |= mod_bit(st.mod1_idx); }
                if (state & 0x0010) != 0 { locked |= mod_bit(st.mod2_idx); }
                if (state & 0x0020) != 0 { depressed |= mod_bit(st.mod3_idx); }
                if (state & 0x0040) != 0 { depressed |= mod_bit(st.mod4_idx); }
                if (state & 0x0080) != 0 { depressed |= mod_bit(st.mod5_idx); }
                let group = ((state >> 13) & 0x03) as u32;
                unsafe {
                    xkb::xkb_state_update_mask(st.xkb_state, depressed, 0, locked, 0, 0, group);
                    let sym = xkb::xkb_state_key_get_one_sym(st.xkb_state, keycode as u32);
                    if sym != xkb::XKB_KEY_NO_SYMBOL {
                        return sym;
                    }
                }
            }
            0
        }

        fn on_popup_update(&self, update: &PanelUpdate, caret: CaretRect) {
            let Some(pc) = &self.popup_controller else {
                return;
            };
            let (lang, trad, icon) = self.app.with_core_mut(|c| {
                let l = c.language();
                (l, l == Lang::Chinese && c.alternate(), c.icon())
            });
            pc.show_update(
                PopupBackend::X11,
                update,
                lang,
                self.app.ui_language(),
                trad,
                &icon,
                caret,
            );
        }

        fn on_popup_reposition(&self, caret: CaretRect) {
            if let Some(pc) = &self.popup_controller {
                pc.reposition_x11(caret);
            }
        }

        fn on_popup_hide(&self) {
            if let Some(pc) = &self.popup_controller {
                pc.hide(true);
            }
        }

        fn on_popup_hide_notice(&self) {
            if let Some(pc) = &self.popup_controller {
                pc.hide_notice();
            }
        }
    }

    impl Drop for XimServer {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(has_system_libs)]
pub use live::XimServer;
