//! Binary wire protocol between `sebtype.dll` (x64 & x86 TSF text service) and
//! `sebtype-server.exe` over the per-session named pipe, plus [`Composer`] ownership tracking,
//! `left_in_field`, and [`DrawQueue`].

use sebtype_core::{
    modifier, Candidate, Key, Lang, MenuItem, MenuItemKind, Page, Preedit, Segment,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Op {
    /// key, lang (the app's), learning (the field's): true in reply.taken when the core took it
    Key,
    /// index: a click on a candidate of the page
    Select,
    /// next: the window's page arrows
    Page,
    /// lang, learning: focus came to a text field of an app in this language
    FocusIn,
    /// focus left it: what is being typed is dropped
    FocusOut,
    /// lang: Windows switched to this language's profile
    Language,
    /// index: a pick in the tray menu (an item of reply.menu)
    Menu,
    /// a left click on the tray button: English letters and back
    Latin,
    /// nothing, just the state
    #[default]
    State,
    /// setup or the Configurator changed settings or data; reply.busy until it is applied
    Deploy,
    /// save learned words and merge other devices' data; reply.busy until done
    Sync,
    /// the server exits (setup)
    Quit,
    /// Japanese engine saves and reloads its stores (setup, the Configurator)
    Mozc,
    /// lang: its icon in reply.icon while it isn't ready, and nothing else; changes nothing (#275)
    Ready,
    /// what is being typed is dropped: the server answers again after keys the app stopped waiting for
    Reset,
    /// Deploy once typing is idle (#373); reply.busy until done
    DeployWhenIdle,
    /// Japanese reload once typing is idle (#373); reply.busy until done
    MozcWhenIdle,
    /// lang: its engine forgets what it learned (the Configurator, #375); reply.busy until it is done
    Forget,
    /// the core reads sebtype.conf again: the Configurator changed settings (#374)
    Settings,
    /// the candidates again, while reply.updating: reply.refreshed when this app is still typing (#495)
    Refresh,
    /// index (offset), count (max_count): candidate window for the PC expanded box (#849)
    Candidates,
    /// index (global candidate index): pick a candidate from the expanded box (#849)
    SelectAt,
    /// index (global candidate index): sync highlight when collapsing the expanded box (#849)
    HighlightAt,
    /// Future or unknown op code from a newer client: answered with current state instead of
    /// dropping the connection (preserving exit-code 7 "server too old" semantics).
    Unknown(u32),
}

impl Op {
    pub const fn to_u32(self) -> u32 {
        match self {
            Self::Key => 0,
            Self::Select => 1,
            Self::Page => 2,
            Self::FocusIn => 3,
            Self::FocusOut => 4,
            Self::Language => 5,
            Self::Menu => 6,
            Self::Latin => 7,
            Self::State => 8,
            Self::Deploy => 9,
            Self::Sync => 10,
            Self::Quit => 11,
            Self::Mozc => 12,
            Self::Ready => 13,
            Self::Reset => 14,
            Self::DeployWhenIdle => 15,
            Self::MozcWhenIdle => 16,
            Self::Forget => 17,
            Self::Settings => 18,
            Self::Refresh => 19,
            Self::Candidates => 20,
            Self::SelectAt => 21,
            Self::HighlightAt => 22,
            Self::Unknown(v) => v,
        }
    }

    pub const fn from_u32(v: u32) -> Self {
        match v {
            0 => Self::Key,
            1 => Self::Select,
            2 => Self::Page,
            3 => Self::FocusIn,
            4 => Self::FocusOut,
            5 => Self::Language,
            6 => Self::Menu,
            7 => Self::Latin,
            8 => Self::State,
            9 => Self::Deploy,
            10 => Self::Sync,
            11 => Self::Quit,
            12 => Self::Mozc,
            13 => Self::Ready,
            14 => Self::Reset,
            15 => Self::DeployWhenIdle,
            16 => Self::MozcWhenIdle,
            17 => Self::Forget,
            18 => Self::Settings,
            19 => Self::Refresh,
            20 => Self::Candidates,
            21 => Self::SelectAt,
            22 => Self::HighlightAt,
            other => Self::Unknown(other),
        }
    }
}

pub const fn lang_to_u32(lang: Lang) -> u32 {
    match lang {
        Lang::English => 0,
        Lang::Chinese => 1,
        Lang::Japanese => 2,
        Lang::Wubi => 3,
    }
}

pub const fn lang_from_u32(v: u32) -> Option<Lang> {
    match v {
        0 => Some(Lang::English),
        1 => Some(Lang::Chinese),
        2 => Some(Lang::Japanese),
        3 => Some(Lang::Wubi),
        _ => None,
    }
}

pub const fn menu_kind_to_u32(kind: MenuItemKind) -> u32 {
    match kind {
        MenuItemKind::Language => 0,
        MenuItemKind::Switch => 1,
        MenuItemKind::Separator => 2,
    }
}

pub const fn menu_kind_from_u32(v: u32) -> Option<MenuItemKind> {
    match v {
        0 => Some(MenuItemKind::Language),
        1 => Some(MenuItemKind::Switch),
        2 => Some(MenuItemKind::Separator),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub op: Op,
    pub key: Key,
    pub index: i32,
    pub next: bool,
    pub lang: Lang,
    /// False in a private field (a browser's private window): nothing typed is learned.
    pub learning: bool,
    /// The app (its process id), from pipe's Guarded; 0 from a text service before #275.
    pub client: u32,
    /// Surrounding text before caret (TSF ITfRange::GetText) or Ctrl+Backspace undo (#376, #815).
    pub before: String,
    /// The app's thread that asks (Guarded, #674); 0 from an older text service.
    pub thread: u32,
    /// True when `before` was freshly read from the app's TSF text store (#815).
    pub has_before: bool,
    /// Max candidates requested by `Op::Candidates` (0 = default, #849).
    pub count: i32,
    /// True when the focused TSF field reported `IS_PASSWORD` (`Field::Password` defense-in-depth, #963).
    pub password: bool,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            op: Op::State,
            key: Key::default(),
            index: 0,
            next: false,
            lang: Lang::English,
            learning: true,
            client: 0,
            before: String::new(),
            thread: 0,
            has_before: false,
            count: 0,
            password: false,
        }
    }
}

impl Request {
    pub fn new(op: Op) -> Self {
        Self {
            op,
            ..Self::default()
        }
    }
}

/// Which app's typing the server's one core holds: the last to send a key or a pick, and its thread.
/// A Reset drops what is being typed only when it is that app's (#275); a Refresh reads it, and a
/// FocusOut commits it, only for that thread's text service (#674, #688).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Composer {
    pub client: u32,
    pub thread: u32,
}

impl Composer {
    pub const fn active(&self) -> bool {
        self.client != 0 || self.thread != 0
    }

    pub const fn mine(&self, q: &Request) -> bool {
        q.client == self.client && q.thread == self.thread
    }

    /// A key-up from another app or thread than the one typing, late from the app typed in before:
    /// it neither takes the typing over nor reaches the core.
    pub const fn ignores(&self, q: &Request) -> bool {
        matches!(q.op, Op::Key) && q.key.release && !self.mine(q)
    }

    /// Whether `q` is a key or a pick from another app or thread than the one typing (#688).
    pub const fn takes_over(&self, q: &Request) -> bool {
        matches!(
            q.op,
            Op::Key | Op::Select | Op::Page | Op::Latin | Op::Menu | Op::SelectAt | Op::HighlightAt
        ) && !self.mine(q)
    }

    /// Clears active composer ownership (e.g. dropped for another app's FocusIn / Language).
    pub fn drop_owner(&mut self) {
        self.client = 0;
        self.thread = 0;
    }

    /// Whether `q` is a Reset that may drop what is being typed, or a Refresh / Candidates / FocusOut
    /// that may read or commit it; a key or a pick makes `q`'s app and thread the ones typing.
    pub fn resets(&mut self, q: &Request) -> bool {
        if matches!(
            q.op,
            Op::Key | Op::Select | Op::Page | Op::Latin | Op::Menu | Op::SelectAt | Op::HighlightAt
        ) {
            self.client = q.client;
            self.thread = q.thread;
        }
        if q.op == Op::Reset {
            return q.client == self.client
                && (q.thread == 0 || self.thread == 0 || q.thread == self.thread);
        }
        matches!(q.op, Op::Refresh | Op::Candidates | Op::FocusOut) && self.mine(q)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub taken: bool,
    pub commit: String,
    pub preedit: Preedit,
    pub page: Page,
    pub aux: String,
    pub lang: Lang,
    /// `pc/icons` name: `zh`, `zh-a`, `zh-caps`, `hira`, `kata`, `ja-a`, `ja-caps`
    pub icon: String,
    pub menu: Vec<MenuItem>,
    pub notice: String,
    pub busy: bool,
    pub forgets: bool,
    pub lang_busy: bool,
    pub forget_error: String,
    pub delete_before: i32,
    pub settings: bool,
    pub updating: bool,
    pub refreshed: bool,
    pub keeps: bool,
    pub pending: bool,
    pub list_coming: bool,
    pub has_more: bool,
    pub highlighted: i32,
    pub page_size: i32,
}

impl Default for Reply {
    fn default() -> Self {
        Self {
            taken: false,
            commit: String::new(),
            preedit: Preedit::default(),
            page: Page::default(),
            aux: String::new(),
            lang: Lang::English,
            icon: String::new(),
            menu: Vec::new(),
            notice: String::new(),
            busy: false,
            forgets: false,
            lang_busy: false,
            forget_error: String::new(),
            delete_before: 0,
            settings: false,
            updating: false,
            refreshed: false,
            keeps: false,
            pending: false,
            list_coming: false,
            has_more: false,
            highlighted: -1,
            page_size: 0,
        }
    }
}

/// What a text service types into the field its focus or composition leaves (#277, #688).
pub fn left_in_field(answered: bool, reply: &Reply, unsent: &str, shown: &Preedit) -> String {
    let mut text = unsent.to_owned();
    if answered && !reply.pending {
        text.push_str(&reply.commit);
        return text;
    }
    for seg in &shown.segments {
        text.push_str(&seg.text);
    }
    text
}

/// Keys waiting for the candidate window to draw what a key's reply brought (#662).
#[derive(Clone, Debug)]
pub struct DrawQueue<Extra> {
    pub pending: bool,
    pub since: u32,
    pub keys: Vec<(Request, Extra)>,
}

impl<Extra> Default for DrawQueue<Extra> {
    fn default() -> Self {
        Self {
            pending: false,
            since: 0,
            keys: Vec::new(),
        }
    }
}

impl<Extra> DrawQueue<Extra> {
    pub const WAIT_MS: u32 = 1000;

    pub fn acts_on_list(k: &Key) -> bool {
        let s = k.sym;
        !k.release
            && (k.mods & (modifier::CTRL | modifier::ALT)) == 0
            && (s == b' ' as u32
                || (s > 0x20 && s < 0x7f && !(s as u8).is_ascii_alphabetic() && s != b'\'' as u32)
                || (0xffb0..=0xffb9).contains(&s)
                || matches!(s, 0xff52 | 0xff54 | 0xff55 | 0xff56))
    }

    pub const fn modifier_key(k: &Key) -> bool {
        k.sym >= 0xffe1 && k.sym <= 0xffee
    }

    pub fn ask(&mut self, now: u32) {
        self.pending = true;
        self.since = now;
    }

    pub const fn expired(&self, now: u32) -> bool {
        now.wrapping_sub(self.since) >= Self::WAIT_MS
    }

    pub fn holds(&mut self, q: Request, extra: Extra, now: u32) -> bool {
        if !self.pending
            || self.expired(now)
            || Self::modifier_key(&q.key)
            || (self.keys.is_empty() && !Self::acts_on_list(&q.key))
        {
            return false;
        }
        self.keys.push((q, extra));
        true
    }

    pub fn drawn(&mut self) -> Vec<(Request, Extra)> {
        self.pending = false;
        std::mem::take(&mut self.keys)
    }
}

struct Writer {
    out: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self {
            out: Vec::with_capacity(256),
        }
    }

    fn u32(&mut self, v: u32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    fn i32(&mut self, v: i32) {
        self.u32(v as u32);
    }

    fn b(&mut self, v: bool) {
        self.out.push(u8::from(v));
    }

    fn s(&mut self, v: &str) {
        self.u32(v.len() as u32);
        self.out.extend_from_slice(v.as_bytes());
    }
}

struct Reader<'a> {
    input: &'a [u8],
    pos: usize,
    ok: bool,
}

impl<'a> Reader<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            pos: 0,
            ok: true,
        }
    }

    fn ok(&self) -> bool {
        self.ok
    }

    fn at_end(&self) -> bool {
        self.pos == self.input.len()
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if !self.ok || self.input.len() - self.pos < n {
            self.ok = false;
            return None;
        }
        let slice = &self.input[self.pos..self.pos + n];
        self.pos += n;
        Some(slice)
    }

    fn u32(&mut self) -> u32 {
        match self.take(4) {
            Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            None => 0,
        }
    }

    fn i32(&mut self) -> i32 {
        self.u32() as i32
    }

    fn b(&mut self) -> bool {
        self.take(1).is_some_and(|b| b[0] != 0)
    }

    fn s(&mut self) -> String {
        let n = self.u32() as usize;
        match self.take(n) {
            Some(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            None => String::new(),
        }
    }

    fn count(&mut self, max: u32) -> Option<usize> {
        let n = self.u32();
        if !self.ok || n > max {
            self.ok = false;
            return None;
        }
        Some(n as usize)
    }
}

pub fn encode_request(r: &Request) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(r.op.to_u32());
    w.u32(r.key.sym);
    w.u32(r.key.mods);
    w.b(r.key.release);
    w.i32(r.index);
    w.b(r.next);
    w.u32(lang_to_u32(r.lang));
    w.b(r.learning);
    w.u32(r.client);
    w.s(&r.before);
    w.u32(r.thread);
    w.b(r.has_before);
    if r.count != 0 || r.password {
        w.i32(r.count);
        if r.password {
            w.b(true);
        }
    }
    w.out
}

pub fn decode_request(input: &[u8]) -> Option<Request> {
    let mut rd = Reader::new(input);
    let op = Op::from_u32(rd.u32());
    let sym = rd.u32();
    let mods = rd.u32();
    let release = rd.b();
    let index = rd.i32();
    let next = rd.b();
    let lang_raw = rd.u32();
    let lang = match lang_from_u32(lang_raw) {
        Some(lang) => lang,
        None => {
            rd.ok = false;
            Lang::English
        }
    };
    // Older text services send shorter requests without trailing fields (#270, #275, #376, #674, #815, #849, #963).
    let learning = rd.at_end() || rd.b();
    let client = if rd.at_end() { 0 } else { rd.u32() };
    let before = if rd.at_end() { String::new() } else { rd.s() };
    let thread = if rd.at_end() { 0 } else { rd.u32() };
    let has_before = !rd.at_end() && rd.b();
    let count = if rd.at_end() { 0 } else { rd.i32() };
    let password = !rd.at_end() && rd.b();
    let r = Request {
        op,
        key: Key {
            sym,
            mods,
            release,
            ..Key::default()
        },
        index,
        next,
        lang,
        learning,
        client,
        before,
        thread,
        has_before,
        count,
        password,
    };
    rd.ok().then_some(r)
}

pub fn encode_reply(r: &Reply) -> Vec<u8> {
    let mut w = Writer::new();
    w.b(r.taken);
    w.s(&r.commit);
    w.u32(r.preedit.segments.len() as u32);
    for s in &r.preedit.segments {
        w.s(&s.text);
        w.b(s.underline);
        w.b(s.highlight);
    }
    w.i32(r.preedit.cursor);
    w.u32(r.page.items.len() as u32);
    for c in &r.page.items {
        w.s(&c.text);
        w.s(&c.comment);
    }
    w.u32(r.page.labels.len() as u32);
    for l in &r.page.labels {
        w.s(l);
    }
    w.i32(r.page.cursor);
    w.b(r.page.has_prev);
    w.b(r.page.has_next);
    w.s(&r.aux);
    w.u32(lang_to_u32(r.lang));
    w.s(&r.icon);
    w.u32(r.menu.len() as u32);
    for m in &r.menu {
        w.u32(menu_kind_to_u32(m.kind));
        w.s(&m.label);
        w.s(&m.icon);
        w.b(m.checked);
        w.u32(lang_to_u32(m.lang));
    }
    w.s(&r.notice);
    w.b(r.busy);
    w.b(r.forgets);
    w.b(r.lang_busy);
    w.s(&r.forget_error);
    w.i32(r.delete_before);
    w.b(r.settings);
    w.b(r.updating);
    w.b(r.refreshed);
    w.b(r.keeps);
    w.b(r.pending);
    w.b(r.list_coming);
    w.b(r.has_more);
    w.i32(r.highlighted);
    w.i32(r.page_size);
    // Optional suffix, one byte per item in page order. Older TIPs ignore it.
    if r.page.items.iter().any(|item| item.learned) {
        for item in &r.page.items {
            w.b(item.learned);
        }
    }
    w.out
}

pub fn decode_reply(input: &[u8]) -> Option<Reply> {
    let mut rd = Reader::new(input);
    let taken = rd.b();
    let commit = rd.s();

    let seg_count = rd.count(1024)?;
    let mut segments = Vec::with_capacity(seg_count);
    for _ in 0..seg_count {
        let text = rd.s();
        let underline = rd.b();
        let highlight = rd.b();
        segments.push(Segment {
            text,
            underline,
            highlight,
        });
    }
    let preedit_cursor = rd.i32();

    let item_count = rd.count(1024)?;
    let mut items = Vec::with_capacity(item_count);
    for _ in 0..item_count {
        let text = rd.s();
        let comment = rd.s();
        items.push(Candidate {
            text,
            comment,
            ..Candidate::default()
        });
    }

    let label_count = rd.count(1024)?;
    let mut labels = Vec::with_capacity(label_count);
    for _ in 0..label_count {
        labels.push(rd.s());
    }
    let page_cursor = rd.i32();
    let has_prev = rd.b();
    let has_next = rd.b();

    let aux = rd.s();
    let lang = match lang_from_u32(rd.u32()) {
        Some(lang) => lang,
        None => {
            rd.ok = false;
            Lang::English
        }
    };
    let icon = rd.s();

    let menu_count = rd.count(64)?;
    let mut menu = Vec::with_capacity(menu_count);
    for _ in 0..menu_count {
        let kind = match menu_kind_from_u32(rd.u32()) {
            Some(k) => k,
            None => {
                rd.ok = false;
                MenuItemKind::Separator
            }
        };
        let label = rd.s();
        let icon = rd.s();
        let checked = rd.b();
        let lang = match lang_from_u32(rd.u32()) {
            Some(l) => l,
            None => {
                rd.ok = false;
                Lang::English
            }
        };
        menu.push(MenuItem {
            kind,
            label,
            icon,
            checked,
            lang,
        });
    }

    let notice = rd.s();
    let busy = rd.b();
    let (forgets, lang_busy, forget_error) = if !rd.at_end() {
        (rd.b(), rd.b(), rd.s())
    } else {
        (false, false, String::new())
    };
    let delete_before = if rd.at_end() { 0 } else { rd.i32() };
    let settings = !rd.at_end() && rd.b();
    let (updating, refreshed) = if !rd.at_end() {
        (rd.b(), rd.b())
    } else {
        (false, false)
    };
    let keeps = !rd.at_end() && rd.b();
    let pending = !rd.at_end() && rd.b();
    let list_coming = !rd.at_end() && rd.b();
    let has_more = !rd.at_end() && rd.b();
    let highlighted = if rd.at_end() { -1 } else { rd.i32() };
    let page_size = if rd.at_end() { 0 } else { rd.i32() };
    if !rd.at_end() {
        for item in &mut items {
            item.learned = rd.b();
        }
    }
    let r = Reply {
        taken,
        commit,
        preedit: Preedit {
            segments,
            cursor: preedit_cursor,
        },
        page: Page {
            items,
            labels,
            cursor: page_cursor,
            has_prev,
            has_next,
        },
        aux,
        lang,
        icon,
        menu,
        notice,
        busy,
        forgets,
        lang_busy,
        forget_error,
        delete_before,
        settings,
        updating,
        refreshed,
        keeps,
        pending,
        list_coming,
        has_more,
        highlighted,
        page_size,
    };
    rd.ok().then_some(r)
}
