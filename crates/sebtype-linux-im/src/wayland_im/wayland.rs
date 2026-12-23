//! Portable Wayland text-input / output / focus-tracking helpers and protocol constants.

use sebtype_core::{Field, Preedit};

pub const CONTENT_HINT_HIDDEN_TEXT: u32 = 0x40;
pub const CONTENT_HINT_SENSITIVE_DATA: u32 = 0x80;
pub const CONTENT_PURPOSE_PASSWORD: u32 = 8;
pub const CONTENT_PURPOSE_PIN: u32 = 9;

pub const PREEDIT_STYLE_HIGHLIGHT: u32 = 4;
pub const PREEDIT_STYLE_UNDERLINE: u32 = 5;

pub const KEY_STATE_RELEASED: u32 = 0;
pub const KEY_STATE_PRESSED: u32 = 1;
pub const KEY_STATE_REPEATED: u32 = 2;

pub const OUTPUT_TRANSFORM_NORMAL: i32 = 0;
pub const OUTPUT_TRANSFORM_90: i32 = 1;
pub const OUTPUT_TRANSFORM_180: i32 = 2;
pub const OUTPUT_TRANSFORM_270: i32 = 3;
pub const OUTPUT_TRANSFORM_FLIPPED_90: i32 = 5;
pub const OUTPUT_TRANSFORM_FLIPPED_270: i32 = 7;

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
pub struct PreeditStyleSpan {
    pub index: u32,
    pub length: u32,
    pub style: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PreeditPayload {
    pub text: String,
    pub commit_text: String,
    pub cursor_bytes: i32,
    pub styles: Vec<PreeditStyleSpan>,
}

pub fn content_policy_from_text_input(hint: u32, purpose: u32) -> ContentPolicy {
    if purpose == CONTENT_PURPOSE_PASSWORD
        || purpose == CONTENT_PURPOSE_PIN
        || (hint & CONTENT_HINT_HIDDEN_TEXT) != 0
    {
        return ContentPolicy {
            bypass_ime: true,
            field: Field::Password,
            learning: false,
        };
    }
    if (hint & CONTENT_HINT_SENSITIVE_DATA) != 0 {
        return ContentPolicy {
            bypass_ime: false,
            field: Field::Text,
            learning: false,
        };
    }
    ContentPolicy::default()
}

/// Clamps `idx` to `s.len()` and walks back to the nearest valid UTF-8 character boundary.
pub(crate) fn floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub fn utf8_delete_bytes_before(
    surrounding_text: &str,
    cursor_bytes: u32,
    delete_code_points: i32,
) -> u32 {
    if delete_code_points <= 0 || surrounding_text.is_empty() || cursor_bytes == 0 {
        return 0;
    }
    let bytes = surrounding_text.as_bytes();
    let mut pos = floor_char_boundary(surrounding_text, cursor_bytes as usize);
    let start = pos;
    let mut remaining = delete_code_points;
    while pos > 0 && remaining > 0 {
        pos -= 1;
        while pos > 0 && (bytes[pos] & 0xc0) == 0x80 {
            pos -= 1;
        }
        remaining -= 1;
    }
    (start - pos) as u32
}

pub fn build_preedit_payload(preedit: &Preedit, unfinished: &str) -> PreeditPayload {
    let mut out = PreeditPayload::default();
    let mut byte_offset: u32 = 0;
    for seg in &preedit.segments {
        let len = seg.text.len() as u32;
        out.text.push_str(&seg.text);
        if len > 0 {
            if seg.underline {
                out.styles.push(PreeditStyleSpan {
                    index: byte_offset,
                    length: len,
                    style: PREEDIT_STYLE_UNDERLINE,
                });
            }
            if seg.highlight {
                out.styles.push(PreeditStyleSpan {
                    index: byte_offset,
                    length: len,
                    style: PREEDIT_STYLE_HIGHLIGHT,
                });
            }
        }
        byte_offset += len;
    }
    out.commit_text = unfinished.to_string();
    if out.text.is_empty() {
        out.cursor_bytes = 0;
    } else if preedit.cursor < 0 {
        out.cursor_bytes = out.text.len() as i32;
    } else {
        out.cursor_bytes = (preedit.cursor as usize).min(out.text.len()) as i32;
    }
    out
}

pub fn normalize_app_id(app_id: &str, resource_name: &str) -> String {
    let mut chosen = if !app_id.is_empty() {
        app_id
    } else {
        resource_name
    };
    if let Some(stripped) = chosen.strip_suffix(".desktop") {
        chosen = stripped;
    }
    if chosen.is_empty() {
        "wayland-unknown".to_string()
    } else {
        chosen.to_string()
    }
}

pub fn output_logical_width(
    mode_width: i32,
    mode_height: i32,
    transform: i32,
    scale: i32,
) -> f32 {
    let rotated = matches!(
        transform,
        OUTPUT_TRANSFORM_90
            | OUTPUT_TRANSFORM_270
            | OUTPUT_TRANSFORM_FLIPPED_90
            | OUTPUT_TRANSFORM_FLIPPED_270
    );
    let horiz_px = if rotated { mode_height } else { mode_width };
    if horiz_px <= 0 {
        return 0.0;
    }
    (horiz_px as f32) / (scale.max(1) as f32)
}

struct WindowEntry {
    id: u64,
    from_observer: bool,
    app_id: String,
    resource_name: String,
    state: u32,
}

pub struct WindowFocusTracker {
    windows: Vec<WindowEntry>,
    active_id: u64,
    last_active_flag: u32,
    active_app_id: String,
}

impl Default for WindowFocusTracker {
    fn default() -> Self {
        Self {
            windows: Vec::new(),
            active_id: 0,
            last_active_flag: 1,
            active_app_id: "wayland-unknown".to_string(),
        }
    }
}

impl WindowFocusTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_window(&mut self, id: u64, from_observer: bool) {
        if self.windows.iter().any(|w| w.id == id) {
            return;
        }
        self.windows.push(WindowEntry {
            id,
            from_observer,
            app_id: String::new(),
            resource_name: String::new(),
            state: 0,
        });
    }

    pub fn remove_window(&mut self, id: u64) {
        let before = self.windows.len();
        self.windows.retain(|w| w.id != id);
        if self.windows.len() == before {
            return;
        }
        if self.active_id == id {
            self.active_id = 0;
            self.recompute_fallback(self.last_active_flag);
        }
    }

    pub fn remove_observer_windows(&mut self) {
        self.windows.retain(|w| !w.from_observer);
        if self.active_id != 0 && !self.windows.iter().any(|w| w.id == self.active_id) {
            self.active_id = 0;
            self.recompute_fallback(self.last_active_flag);
        }
    }

    pub fn set_app_id(&mut self, id: u64, app_id: &str) {
        if let Some(e) = self.windows.iter_mut().find(|w| w.id == id) {
            e.app_id = app_id.to_string();
            if self.active_id == id {
                self.active_app_id = normalize_app_id(&e.app_id, &e.resource_name);
            }
        }
    }

    pub fn set_resource_name(&mut self, id: u64, resource_name: &str) {
        if let Some(e) = self.windows.iter_mut().find(|w| w.id == id) {
            e.resource_name = resource_name.to_string();
            if self.active_id == id {
                self.active_app_id = normalize_app_id(&e.app_id, &e.resource_name);
            }
        }
    }

    pub fn set_state(&mut self, id: u64, flags: u32, active_flag: u32) -> bool {
        self.last_active_flag = active_flag;
        let Some(idx) = self.windows.iter().position(|w| w.id == id) else {
            return false;
        };
        let was_active = (self.windows[idx].state & active_flag) != 0;
        let now_active = (flags & active_flag) != 0;
        self.windows[idx].state = flags;

        if now_active && !was_active {
            self.active_id = id;
            let next = normalize_app_id(
                &self.windows[idx].app_id,
                &self.windows[idx].resource_name,
            );
            if next != self.active_app_id {
                self.active_app_id = next;
                return true;
            }
            return false;
        }
        if !now_active && self.active_id == id {
            self.active_id = 0;
            return self.recompute_fallback(active_flag);
        }
        if now_active && self.active_id == 0 {
            self.active_id = id;
            let next = normalize_app_id(
                &self.windows[idx].app_id,
                &self.windows[idx].resource_name,
            );
            if next != self.active_app_id {
                self.active_app_id = next;
                return true;
            }
            return false;
        }
        false
    }

    pub fn active_app_id(&self) -> &str {
        &self.active_app_id
    }

    pub fn has_active_window(&self) -> bool {
        self.active_id != 0
    }

    pub fn size(&self) -> usize {
        self.windows.len()
    }

    fn recompute_fallback(&mut self, active_flag: u32) -> bool {
        if let Some(w) = self.windows.iter().find(|w| (w.state & active_flag) != 0) {
            self.active_id = w.id;
            let next = normalize_app_id(&w.app_id, &w.resource_name);
            if next != self.active_app_id {
                self.active_app_id = next;
                return true;
            }
        }
        false
    }
}
