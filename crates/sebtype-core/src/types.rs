// SebType core: the types the core and its frontends share. Apache-2.0, SebType.

/// X11 modifier bitmasks shared across every frontend.
/// `NO_TAP` (1 << 8, matching X11 Button1Mask) tells Core not to treat a Shift press/release as a
/// bare Shift-tap (e.g. mouse button held/clicked, focus change, or OS shortcut).
pub mod modifier {
    pub const SHIFT: u32 = 1 << 0;
    pub const LOCK: u32 = 1 << 1;
    pub const CTRL: u32 = 1 << 2;
    pub const ALT: u32 = 1 << 3;
    pub const SUPER: u32 = 1 << 6;
    pub const NO_TAP: u32 = 1 << 8;
}

/// Standard X11 keysym constants used by Core and engines.
pub mod keysym {
    pub const SPACE: u32 = 0x0020;
    pub const GRAVE: u32 = 0x0060;
    pub const UPPER_F: u32 = 0x0046;
    pub const LOWER_F: u32 = 0x0066;

    pub const ISO_LEVEL3_SHIFT: u32 = 0xfe03;

    pub const BACK_SPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;

    pub const HOME: u32 = 0xff50;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const END: u32 = 0xff57;

    pub const KP_SPACE: u32 = 0xff80;
    pub const KP_ENTER: u32 = 0xff8d;
    pub const KP_LEFT: u32 = 0xff96;
    pub const KP_UP: u32 = 0xff97;
    pub const KP_RIGHT: u32 = 0xff98;
    pub const KP_DOWN: u32 = 0xff99;
    pub const KP_PAGE_UP: u32 = 0xff9a;
    pub const KP_PAGE_DOWN: u32 = 0xff9b;
    pub const KP_0: u32 = 0xffb0;
    pub const KP_1: u32 = 0xffb1;
    pub const KP_9: u32 = 0xffb9;

    pub const SHIFT_L: u32 = 0xffe1;
    pub const SHIFT_R: u32 = 0xffe2;
    pub const CONTROL_L: u32 = 0xffe3;
    pub const CONTROL_R: u32 = 0xffe4;
    pub const CAPS_LOCK: u32 = 0xffe5;
    pub const ALT_L: u32 = 0xffe9;
    pub const ALT_R: u32 = 0xffea;
    pub const SUPER_L: u32 = 0xffeb;
    pub const SUPER_R: u32 = 0xffec;

    pub const DELETE: u32 = 0xffff;
}

/// A key event in X11 keysym + modifier-bit representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub sym: u32,
    pub mods: u32,
    pub release: bool,
    /// Where a touch keyboard's key was tapped, in the pixels of the `Layout` given to the engine;
    /// `-1` means unknown (the key's centre is taken).
    pub x: i32,
    pub y: i32,
    pub repeat: bool,
}

impl Default for Key {
    fn default() -> Self {
        Self {
            sym: 0,
            mods: 0,
            release: false,
            x: -1,
            y: -1,
            repeat: false,
        }
    }
}

impl Key {
    pub const fn new(sym: u32, mods: u32, release: bool) -> Self {
        Self {
            sym,
            mods,
            release,
            x: -1,
            y: -1,
            repeat: false,
        }
    }

    pub const fn press(sym: u32, mods: u32) -> Self {
        Self::new(sym, mods, false)
    }

    pub const fn release(sym: u32, mods: u32) -> Self {
        Self::new(sym, mods, true)
    }
}

/// Latin-1 keysyms are their code points; any other Unicode scalar value is X11's Unicode keysym.
pub const fn char_sym(c: char) -> u32 {
    let cp = c as u32;
    if cp < 0x100 {
        cp
    } else {
        0x1000000 + cp
    }
}

/// Shift, Ctrl, Caps Lock, Meta, Alt, Super, Hyper (`0xffe1..=0xffee`) and AltGr (`ISO_Level3_Shift`).
pub const fn is_modifier(sym: u32) -> bool {
    matches!(sym, 0xffe1..=0xffee | keysym::ISO_LEVEL3_SHIFT)
}

/// A key that types: a press other than a modifier's or a Ctrl, Alt or Win shortcut.
/// The first one ends the popup after a switch at once (#449).
pub const fn types_text(k: &Key) -> bool {
    !k.release
        && !is_modifier(k.sym)
        && (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Lang {
    #[default]
    English,
    Chinese,
    Japanese,
    Wubi,
}

/// A touch keyboard's key rectangle in keyboard pixels, for engines that correct near-key taps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyRect {
    pub code: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub keys: Vec<KeyRect>,
}

/// What the text field takes, as a touch keyboard learns it from the field (PCs type in `Text`).
/// `Plain`: a field that wants no suggestions (URLs, e-mail addresses), where 中文 types letters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Field {
    #[default]
    Text,
    Plain,
    Number,
    Phone,
    Password,
}

/// Keyboard mode on screen: kana (romaji), letters (26-key QWERTY), symbols, or 9-key (T9 / 九宫格).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Keys {
    #[default]
    Kana,
    Letters,
    Symbols,
    NineKey,
}

/// What a frontend does to the field's text around a commit, in characters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edit {
    pub delete_before: i32,
    pub delete_after: i32,
    pub cursor: i32,
    pub recompose: bool,
    pub compose_before: i32,
    pub compose_after: i32,
}

impl Edit {
    pub const fn is_empty(&self) -> bool {
        self.delete_before == 0
            && self.delete_after == 0
            && self.cursor == 0
            && !self.recompose
            && self.compose_before == 0
            && self.compose_after == 0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub underline: bool,
    pub highlight: bool,
}

impl Segment {
    pub fn new(text: impl Into<String>, underline: bool, highlight: bool) -> Self {
        Self {
            text: text.into(),
            underline,
            highlight,
        }
    }
}

/// What is being typed. `cursor` is in bytes, `-1` for none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preedit {
    pub segments: Vec<Segment>,
    pub cursor: i32,
}

impl Default for Preedit {
    fn default() -> Self {
        Self {
            segments: Vec::new(),
            cursor: -1,
        }
    }
}

impl Preedit {
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    pub fn text(&self) -> String {
        let cap: usize = self.segments.iter().map(|s| s.text.len()).sum();
        let mut s = String::with_capacity(cap);
        for seg in &self.segments {
            s.push_str(&seg.text);
        }
        s
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidate {
    pub text: String,
    pub comment: String,
    /// First candidate only: a word from the user dictionary (#369).
    pub learned: bool,
    /// First candidate only: a sentence pieced together (#503).
    pub sentence: bool,
    /// Covers only a prefix of the active input (not whole composition).
    pub partial: bool,
}

impl Candidate {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
}

/// One page of candidates as the window shows it. `labels` is empty when keys don't pick them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub items: Vec<Candidate>,
    pub labels: Vec<String>,
    pub cursor: i32,
    pub has_prev: bool,
    pub has_next: bool,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            labels: Vec::new(),
            cursor: -1,
            has_prev: false,
            has_next: false,
        }
    }
}

impl Page {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MenuItemKind {
    Language,
    Switch,
    #[default]
    Separator,
}

/// A tray menu entry. Frontends add their platform's own items (Linux: Restart, Exit) after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuItem {
    pub kind: MenuItemKind,
    pub label: String,
    /// Language items: the language's icon id.
    pub icon: String,
    pub checked: bool,
    /// Language items.
    pub lang: Lang,
}

impl MenuItem {
    pub fn separator() -> Self {
        Self::default()
    }

    pub fn language(
        lang: Lang,
        label: impl Into<String>,
        icon: impl Into<String>,
        checked: bool,
    ) -> Self {
        Self {
            kind: MenuItemKind::Language,
            label: label.into(),
            icon: icon.into(),
            checked,
            lang,
        }
    }

    pub fn switch(label: impl Into<String>) -> Self {
        Self {
            kind: MenuItemKind::Switch,
            label: label.into(),
            icon: String::new(),
            checked: false,
            lang: Lang::English,
        }
    }
}
