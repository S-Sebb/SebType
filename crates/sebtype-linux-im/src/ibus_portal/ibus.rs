//! Portable IBus protocol constants, key/content-policy translation, and UTF-8 / preedit helpers.

use sebtype_core::{modifier, Field, Key, Preedit};

use crate::app::{
    extract_surrounding_context as app_extract_surrounding_context, SurroundingContext,
    MAX_SURROUNDING_AFTER_BYTES, MAX_SURROUNDING_BEFORE_BYTES,
};

pub const SHIFT_MASK: u32 = 1 << 0;
pub const LOCK_MASK: u32 = 1 << 1;
pub const CONTROL_MASK: u32 = 1 << 2;
pub const MOD1_MASK: u32 = 1 << 3;
pub const MOD4_MASK: u32 = 1 << 6;
pub const BUTTON_MASK: u32 = 0x1f00;
pub const SUPER_MASK: u32 = 1 << 26;
pub const RELEASE_MASK: u32 = 1 << 30;

pub const CAP_PREEDIT_TEXT: u32 = 1 << 0;
pub const CAP_AUXILIARY_TEXT: u32 = 1 << 1;
pub const CAP_LOOKUP_TABLE: u32 = 1 << 2;
pub const CAP_FOCUS: u32 = 1 << 3;
pub const CAP_PROPERTY: u32 = 1 << 4;
pub const CAP_SURROUNDING_TEXT: u32 = 1 << 5;

pub const PURPOSE_PASSWORD: u32 = 8;
pub const PURPOSE_PIN: u32 = 9;
pub const HINT_PRIVATE: u32 = 1 << 11;
pub const HINT_HIDDEN_TEXT: u32 = 1 << 12;

pub const ATTR_TYPE_UNDERLINE: u32 = 1;
pub const ATTR_TYPE_FOREGROUND: u32 = 2;
pub const ATTR_TYPE_BACKGROUND: u32 = 3;
pub const ATTR_UNDERLINE_SINGLE: u32 = 1;

pub const PREEDIT_CLEAR: u32 = 0;
pub const PREEDIT_COMMIT: u32 = 1;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ContentPolicy {
    pub bypass_ime: bool,
    pub field: Field,
    pub learning: bool,
}

impl Default for ContentPolicy {
    fn default() -> Self {
        Self {
            bypass_ime: false,
            field: Field::Text,
            learning: true,
        }
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub struct PreeditAttr {
    pub attr_type: u32,
    pub value: u32,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PreeditData {
    pub text: String,
    pub attrs: Vec<PreeditAttr>,
    pub cursor_pos: u32,
    pub visible: bool,
}

pub fn key_from_ibus(keyval: u32, state: u32) -> Key {
    let mut mods = 0u32;
    if (state & SHIFT_MASK) != 0 {
        mods |= modifier::SHIFT;
    }
    if (state & LOCK_MASK) != 0 {
        mods |= modifier::LOCK;
    }
    if (state & CONTROL_MASK) != 0 {
        mods |= modifier::CTRL;
    }
    if (state & MOD1_MASK) != 0 {
        mods |= modifier::ALT;
    }
    if (state & (MOD4_MASK | SUPER_MASK)) != 0 {
        mods |= modifier::SUPER;
    }
    if (state & BUTTON_MASK) != 0 {
        mods |= modifier::NO_TAP;
    }
    Key::new(keyval, mods, (state & RELEASE_MASK) != 0)
}

pub fn content_policy_from_ibus(purpose: u32, hints: u32) -> ContentPolicy {
    if purpose == PURPOSE_PASSWORD || purpose == PURPOSE_PIN || (hints & HINT_HIDDEN_TEXT) != 0 {
        return ContentPolicy {
            bypass_ime: true,
            field: Field::Password,
            learning: false,
        };
    }
    if (hints & HINT_PRIVATE) != 0 {
        return ContentPolicy {
            bypass_ime: false,
            field: Field::Text,
            learning: false,
        };
    }
    ContentPolicy::default()
}

pub fn normalize_client_name(mut name: &str) -> &str {
    for prefix in [
        "gtk-im:",
        "gtk2-im:",
        "gtk3-im:",
        "gtk4-im:",
        "xim:",
        "ibus-x11:",
        "ibus:",
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            name = rest;
            break;
        }
    }
    if matches!(
        name,
        "" | "(null)"
            | "QIBusInputContext"
            | "gtk-im"
            | "gtk2-im"
            | "gtk3-im"
            | "gtk4-im"
            | "xim"
            | "ibus-x11"
            | "ibus"
            | "fake"
    ) {
        return "";
    }
    name
}

pub fn is_generic_client_name(name: &str) -> bool {
    normalize_client_name(name).is_empty()
}

pub fn scope_from_authenticated_pid(pid: i32) -> String {
    if pid <= 0 {
        return String::new();
    }
    format!("ibus-pid:{pid}")
}

pub fn utf8_code_point_count(text: &str) -> usize {
    text.as_bytes()
        .iter()
        .filter(|&&c| (c & 0xc0) != 0x80)
        .count()
}

pub fn utf8_byte_offset_for_code_points(text: &str, code_points: usize) -> usize {
    let bytes = text.as_bytes();
    let mut seen = 0usize;
    let mut i = 0usize;
    while i < bytes.len() && seen < code_points {
        let c = bytes[i];
        let step = if (c & 0x80) == 0 {
            1
        } else if (c & 0xe0) == 0xc0 {
            2
        } else if (c & 0xf0) == 0xe0 {
            3
        } else if (c & 0xf8) == 0xf0 {
            4
        } else {
            1
        };
        i = (i + step).min(bytes.len());
        seen += 1;
    }
    i
}

pub fn utf8_code_points_in_prefix(text: &str, byte_offset: usize) -> u32 {
    let clamped = byte_offset.min(text.len());
    text.as_bytes()[..clamped]
        .iter()
        .filter(|&&c| (c & 0xc0) != 0x80)
        .count() as u32
}

pub fn extract_surrounding_context(
    text: &str,
    cursor_code_points: u32,
    anchor_code_points: u32,
) -> SurroundingContext {
    let cursor_bytes = utf8_byte_offset_for_code_points(text, cursor_code_points as usize) as u32;
    let anchor_bytes = utf8_byte_offset_for_code_points(text, anchor_code_points as usize) as u32;
    app_extract_surrounding_context(
        text,
        cursor_bytes,
        anchor_bytes,
        MAX_SURROUNDING_BEFORE_BYTES,
        MAX_SURROUNDING_AFTER_BYTES,
    )
}

pub fn build_preedit_data(preedit: &Preedit) -> PreeditData {
    let mut out = PreeditData::default();
    let mut cp_pos: u32 = 0;
    for seg in &preedit.segments {
        let seg_len = utf8_code_point_count(&seg.text) as u32;
        out.text.push_str(&seg.text);
        if seg_len > 0 {
            if seg.underline {
                out.attrs.push(PreeditAttr {
                    attr_type: ATTR_TYPE_UNDERLINE,
                    value: ATTR_UNDERLINE_SINGLE,
                    start: cp_pos,
                    end: cp_pos + seg_len,
                });
            }
            if seg.highlight {
                out.attrs.push(PreeditAttr {
                    attr_type: ATTR_TYPE_FOREGROUND,
                    value: 0x00ff_ffff,
                    start: cp_pos,
                    end: cp_pos + seg_len,
                });
                out.attrs.push(PreeditAttr {
                    attr_type: ATTR_TYPE_BACKGROUND,
                    value: 0x00c2_506a,
                    start: cp_pos,
                    end: cp_pos + seg_len,
                });
            }
        }
        cp_pos += seg_len;
    }
    out.visible = !out.text.is_empty();
    if !out.visible {
        out.cursor_pos = 0;
    } else if preedit.cursor < 0 {
        out.cursor_pos = cp_pos;
    } else {
        out.cursor_pos = utf8_code_points_in_prefix(&out.text, preedit.cursor as usize);
    }
    out
}
