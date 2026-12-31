// SebType core: languages and switching, the hotkeys, the tray menu and the settings. Apache-2.0, SebType.

use std::collections::BTreeMap;
use std::mem;
use std::sync::Arc;
use std::time::Duration;

use crate::engine::Engine;
use crate::not_ready::{not_ready_icon_for, not_ready_notice, Readiness};
use crate::recent_context::{default_clock, Clock, RecentContext, TimePoint};
use crate::settings::Settings;
use crate::types::{
    is_modifier, keysym, modifier, Candidate, Edit, Field, Key, Keys, Lang, Layout, MenuItem,
    MenuItemKind, Page, Preedit,
};

pub const fn is_chinese(lang: Lang) -> bool {
    matches!(lang, Lang::Chinese | Lang::Wubi)
}

pub const fn lang_id(lang: Lang) -> &'static str {
    match lang {
        Lang::Chinese => "zh",
        Lang::Wubi => "wb",
        Lang::Japanese => "ja",
        Lang::English => "en",
    }
}

pub const fn lang_name(lang: Lang) -> &'static str {
    match lang {
        Lang::Chinese => "中文 (拼音)",
        Lang::Wubi => "中文 (五笔)",
        Lang::Japanese => "日本語",
        Lang::English => "English",
    }
}

/// The system's language, as the Configurator picks it (#118): the first locale set in `LANGUAGE`,
/// `LC_ALL`, `LC_MESSAGES`, or `LANG`, when it is 中文 or 日本語; English for any other.
pub fn system_language_with<F>(mut getenv: F) -> Lang
where
    F: FnMut(&str) -> Option<String>,
{
    for var in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
        let Some(v) = getenv(var) else {
            continue;
        };
        let locale = v.split(':').next().unwrap_or("");
        if locale.is_empty() {
            continue;
        }
        if locale.starts_with("zh") {
            return Lang::Chinese;
        }
        if locale.starts_with("ja") {
            return Lang::Japanese;
        }
        return Lang::English;
    }
    Lang::English
}

pub fn system_language() -> Lang {
    system_language_with(|var| std::env::var(var).ok())
}

/// Deferred maintenance chores that drop composition and wait until typing is idle (#373).
/// Executed in enum declaration order (`Deploy`, `ReloadJapanese`, `Save`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Chore {
    Deploy,
    ReloadJapanese,
    Save,
}

const SHIFT_TAP_LIMIT: Duration = Duration::from_millis(500);
const CANCEL_SHIFT_MODS: u32 = modifier::CTRL | modifier::ALT | modifier::SUPER | modifier::NO_TAP;

const fn is_shift(sym: u32) -> bool {
    sym == keysym::SHIFT_L || sym == keysym::SHIFT_R
}

struct Words {
    en: &'static str,
    zh: &'static str,
    ja: &'static str,
}

impl Words {
    const fn in_lang(&self, ui: Lang) -> &'static str {
        match ui {
            Lang::Chinese | Lang::Wubi => self.zh,
            Lang::Japanese => self.ja,
            Lang::English => self.en,
        }
    }
}

const ZH_LATIN: Words = Words {
    en: "Latin Mode",
    zh: "英文字母",
    ja: "英字",
};
const JA_LATIN: Words = Words {
    en: "Direct",
    zh: "英文字母",
    ja: "英字",
};
const KATAKANA: Words = Words {
    en: "Full Katakana",
    zh: "片假名",
    ja: "カタカナ",
};
const HIRAGANA: Words = Words {
    en: "Hiragana",
    zh: "平假名",
    ja: "ひらがな",
};

fn has_session_word_char(s: &str) -> bool {
    s.chars().any(|ch| {
        let cp = ch as u32;
        ch.is_ascii_alphabetic()
            || (0x3400..=0x4dbf).contains(&cp)
            || (0x4e00..=0x9fff).contains(&cp)
            || (0x20000..=0x3134f).contains(&cp)
            || (0x3041..=0x3096).contains(&cp)
            || (0x30a1..=0x30f6).contains(&cp)
    })
}

const fn is_english_word_char(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'\''
}

fn readiness_of(e: Option<&mut Box<dyn Engine>>) -> Readiness {
    let Some(e) = e else {
        return Readiness::Ready;
    };
    if e.busy() {
        Readiness::Preparing
    } else if e.available() {
        Readiness::Ready
    } else {
        Readiness::Unavailable
    }
}

#[derive(Clone, Copy, Debug)]
struct AppLanguages {
    lang: Lang,
    last_other: Option<Lang>,
}

pub type EngineFactory = Box<dyn FnMut(Lang) -> Option<Box<dyn Engine>> + Send>;
pub type ChoreWork = Box<dyn FnOnce(&mut Core) + Send>;

pub struct Core {
    factory: EngineFactory,
    forget_unstarted: Option<Box<dyn FnMut(Lang) + Send>>,
    settings: Settings,
    clock: Clock,
    recent: Arc<RecentContext>,
    engines: BTreeMap<Lang, Box<dyn Engine>>,
    scope: String,
    pending_turn: String,
    edit: Edit,
    lang: Lang,
    ui: Lang,
    last_other: Lang,
    recent_other: Lang,
    own_other: bool,
    apps: BTreeMap<String, AppLanguages>,
    app: String,
    focused_entry: AppLanguages,
    has_focused_entry: bool,
    caps_lock: bool,
    caps_down: bool,
    latin_before_caps: Option<Lang>,
    shift_down: u32,
    shift_at: TimePoint,
    last_key: TimePoint,
    chores: BTreeMap<Chore, ChoreWork>,
    swallow: Vec<u32>,
    commit: String,
    notice: bool,
    not_ready: Readiness,
    warned: bool,
    field: Field,
    field_learning: bool,
    keys: Keys,
    landscape: bool,
    layout: Layout,
    context_before: String,
    context_after: String,
    context_selection: bool,
    context_gen: u64,
    engine_context_gen: BTreeMap<Lang, u64>,
}

impl Core {
    pub const IDLE: Duration = Duration::from_secs(5);

    pub fn new(factory: EngineFactory, settings: Settings, clock: Clock) -> Self {
        let now = clock();
        let recent = Arc::new(RecentContext::new(Arc::clone(&clock)));
        let mut core = Self {
            factory,
            forget_unstarted: None,
            settings: Settings::default(),
            clock,
            recent,
            engines: BTreeMap::new(),
            scope: String::new(),
            pending_turn: String::new(),
            edit: Edit::default(),
            lang: Lang::English,
            ui: Lang::English,
            last_other: Lang::English,
            recent_other: Lang::English,
            own_other: false,
            apps: BTreeMap::new(),
            app: String::new(),
            focused_entry: AppLanguages {
                lang: Lang::English,
                last_other: None,
            },
            has_focused_entry: false,
            caps_lock: false,
            caps_down: false,
            latin_before_caps: None,
            shift_down: 0,
            shift_at: TimePoint::ZERO,
            last_key: now,
            chores: BTreeMap::new(),
            swallow: Vec::new(),
            commit: String::new(),
            notice: false,
            not_ready: Readiness::Ready,
            warned: false,
            field: Field::Text,
            field_learning: true,
            keys: Keys::Kana,
            landscape: false,
            layout: Layout::default(),
            context_before: String::new(),
            context_after: String::new(),
            context_selection: false,
            context_gen: 0,
            engine_context_gen: BTreeMap::new(),
        };
        core.set_settings(settings);
        core.lang = core.settings.languages[0];
        core
    }

    pub fn with_default_clock(factory: EngineFactory, settings: Settings) -> Self {
        Self::new(factory, settings, default_clock())
    }

    pub fn language(&self) -> Lang {
        self.lang
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn both_chinese_enabled(&self) -> bool {
        self.settings.languages.contains(&Lang::Chinese)
            && self.settings.languages.contains(&Lang::Wubi)
    }

    pub fn field(&self) -> Field {
        self.field
    }

    pub fn field_learning(&self) -> bool {
        self.field_learning
    }

    pub fn caps_lock(&self) -> bool {
        self.caps_lock
    }

    pub fn chores_wait(&self) -> bool {
        !self.chores.is_empty()
    }

    pub fn announce(&mut self) {
        self.notice = true;
    }

    pub fn set_ui_language(&mut self, lang: Lang) {
        self.ui = lang;
    }

    pub fn recent_context(&self) -> &Arc<RecentContext> {
        &self.recent
    }

    fn can_record_recent(&self) -> bool {
        self.settings.learning
            && self.field_learning
            && self.field == Field::Text
            && !self.scope.is_empty()
    }

    fn effective_scope(&self) -> String {
        if self.can_record_recent() {
            self.scope.clone()
        } else {
            String::new()
        }
    }

    pub fn active_scope(&self) -> String {
        self.effective_scope()
    }

    fn sync_recent_context(&mut self) {
        let eff = self.effective_scope();
        let rc = Arc::clone(&self.recent);
        for e in self.engines.values_mut() {
            e.set_recent_context(Some(Arc::clone(&rc)), &eff);
        }
    }

    /// Sets the active RAM-only context scope (e.g. Android packageName, Linux appId, Windows client PID).
    /// Strictly opt-in: `focus_app()` and `rebind_app()` clear the active scope.
    pub fn set_scope(&mut self, scope: &str, named: bool) {
        let valid = named && !scope.is_empty() && scope != "wayland-unknown";
        let next_scope = if valid { scope } else { "" };
        if next_scope == self.scope {
            return;
        }
        self.flush_pending_turn();
        // Genuine scope ownership changes/revocations invalidate cached live context so a language
        // switch in another app/PID cannot replay the prior app's text. Preserve the snapshot only
        // when settling or rebinding an initially unscoped same-field Wayland session whose `app`
        // already matches `next_scope`, and skip redundant clearing on initial scope establishment
        // when no prior scope or live context exists.
        let had_live = self.has_live_context();
        let had_prior_scope = !self.scope.is_empty();
        let settling_same_app =
            !had_prior_scope && !next_scope.is_empty() && self.app == next_scope;
        self.scope = next_scope.to_owned();
        self.sync_recent_context();
        if !settling_same_app && (had_live || had_prior_scope) {
            self.invalidate_cached_context();
            let lang = self.lang;
            if self.engines.contains_key(&lang) {
                self.apply_context_to(lang, false);
            }
        }
    }

    pub fn clear_pending_turn(&mut self) {
        self.pending_turn.clear();
    }

    pub fn clear_recent_context(&mut self) {
        self.recent.clear_all();
        self.pending_turn.clear();
    }

    fn has_live_context(&self) -> bool {
        !self.context_before.is_empty() || !self.context_after.is_empty() || self.context_selection
    }

    fn reset_cached_context(&mut self) {
        self.context_before.clear();
        self.context_after.clear();
        self.context_selection = false;
        self.context_gen = 0;
        self.engine_context_gen.clear();
    }

    fn invalidate_cached_context(&mut self) {
        self.context_before.clear();
        self.context_after.clear();
        self.context_selection = false;
        if self.context_gen > 0 || !self.engines.is_empty() {
            self.context_gen = self.context_gen.wrapping_add(1).max(1);
        }
    }

    fn trim_cached_context_before(&mut self, delete_chars: i32) {
        if self.field != Field::Text || self.context_gen == 0 || delete_chars <= 0 {
            return;
        }
        for _ in 0..delete_chars {
            if self.context_before.is_empty() {
                break;
            }
            RecentContext::pop_last_utf8_char(&mut self.context_before);
        }
        self.context_selection = false;
        self.context_gen = self.context_gen.wrapping_add(1).max(1);
        if self.engines.contains_key(&self.lang) {
            self.engine_context_gen.insert(self.lang, self.context_gen);
        }
    }

    fn apply_cached_context_backspace(&mut self) {
        if self.field != Field::Text || self.context_gen == 0 {
            return;
        }
        if self.context_selection {
            self.context_selection = false;
            self.context_gen = self.context_gen.wrapping_add(1).max(1);
            if self.engines.contains_key(&self.lang) {
                self.engine_context_gen.insert(self.lang, self.context_gen);
            }
        } else {
            self.trim_cached_context_before(1);
        }
    }

    fn append_cached_context(&mut self, text: &str) {
        if self.field != Field::Text || self.context_gen == 0 || text.is_empty() {
            return;
        }
        self.context_selection = false;
        self.context_before.push_str(text);
        if self.context_before.len() > RecentContext::MAX_TURN_BYTES_PER_SCOPE {
            self.context_before = RecentContext::utf8_tail(
                &self.context_before,
                RecentContext::MAX_TURN_BYTES_PER_SCOPE,
            );
        }
        self.context_gen = self.context_gen.wrapping_add(1).max(1);
        if self.engines.contains_key(&self.lang) {
            self.engine_context_gen.insert(self.lang, self.context_gen);
        }
    }

    fn apply_context_to(&mut self, lang: Lang, allow_reopen: bool) {
        let Some(e) = self.engines.get_mut(&lang) else {
            return;
        };
        if self
            .context_before
            .as_bytes()
            .last()
            .is_none_or(|&b| !b.is_ascii_digit())
        {
            e.reset_digit_separator();
        }
        if allow_reopen {
            e.set_context(
                &self.context_before,
                &self.context_after,
                self.context_selection,
            );
            self.engine_context_gen.insert(lang, self.context_gen);
            self.collect_edit_from(lang);
        } else {
            e.sync_context(
                &self.context_before,
                &self.context_after,
                self.context_selection,
            );
            let _ = e.take_edit();
            self.engine_context_gen.insert(lang, self.context_gen);
        }
    }

    pub fn set_forget_unstarted(&mut self, f: impl FnMut(Lang) + Send + 'static) {
        self.forget_unstarted = Some(Box::new(f));
    }

    pub fn forget(&mut self) {
        self.clear_recent_context();
        self.reset_cached_context();
        for e in self.engines.values_mut() {
            e.forget();
        }
        if let Some(hook) = self.forget_unstarted.as_mut() {
            for lang in [Lang::English, Lang::Chinese, Lang::Japanese, Lang::Wubi] {
                if !self.engines.contains_key(&lang) {
                    hook(lang);
                }
            }
        }
        if let Some(wb) = self.engines.get_mut(&Lang::Wubi) {
            wb.reload();
        }
    }

    pub fn forget_lang(&mut self, lang: Lang) {
        self.clear_recent_context();
        self.context_before.clear();
        self.context_after.clear();
        self.context_selection = false;
        self.context_gen = self.context_gen.wrapping_add(1).max(1);
        if let Some(e) = self.engine(lang) {
            e.forget();
            self.engine_context_gen.insert(lang, self.context_gen);
        }
        if lang == Lang::Chinese {
            if let Some(wb) = self.engines.get_mut(&Lang::Wubi) {
                wb.reload();
            }
        }
    }

    fn is_other(&self, lang: Lang) -> bool {
        lang != self.settings.languages[0] && self.settings.languages.contains(&lang)
    }

    fn ensure_engine(
        &mut self,
        lang: Lang,
        sync_cached: bool,
    ) -> Option<&mut (dyn Engine + 'static)> {
        if !self.engines.contains_key(&lang) {
            let mut e = (self.factory)(lang)?;
            e.apply_settings(
                &self.settings,
                self.settings.learning && self.field_learning,
            );
            e.set_field(self.field);
            e.set_keys(self.keys, self.landscape);
            let eff = self.effective_scope();
            e.set_recent_context(Some(Arc::clone(&self.recent)), &eff);
            if !self.layout.keys.is_empty() {
                e.set_layout(&self.layout);
            }
            self.engines.insert(lang, e);
            if self.context_gen > 0 {
                if !self.has_live_context() {
                    self.engine_context_gen.insert(lang, self.context_gen);
                } else if sync_cached && lang == self.lang {
                    self.apply_context_to(lang, false);
                }
            }
        }
        self.engines.get_mut(&lang).map(|b| b.as_mut())
    }

    /// Ensures the engine for `lang` is started, returning a mutable reference if available.
    pub fn engine(&mut self, lang: Lang) -> Option<&mut (dyn Engine + 'static)> {
        self.ensure_engine(lang, true)
    }

    pub fn running(&mut self, lang: Lang) -> Option<&mut (dyn Engine + 'static)> {
        self.engines.get_mut(&lang).map(|b| b.as_mut())
    }

    pub fn for_each_engine(&mut self, mut f: impl FnMut(&mut dyn Engine)) {
        for e in self.engines.values_mut() {
            f(e.as_mut());
        }
    }

    fn ensure_current(&mut self) -> bool {
        let lang = self.lang;
        self.engine(lang).is_some()
    }

    fn capture_commit_reading(&mut self, lang: Lang) -> String {
        if !self.can_record_recent() {
            return String::new();
        }
        let Some(e) = self.engines.get_mut(&lang) else {
            return String::new();
        };
        if !e.composing() {
            return String::new();
        }
        if lang == Lang::Chinese {
            let p = e.preedit();
            if p.segments.len() != 1 || !p.segments[0].highlight {
                return String::new();
            }
            let active = &p.segments[0].text;
            let all_pinyin_like = !active.is_empty()
                && active
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b' ' || b == b'\'');
            if all_pinyin_like {
                active.clone()
            } else {
                e.active_input()
            }
        } else if lang == Lang::Japanese {
            e.input()
        } else {
            String::new()
        }
    }

    fn collect_edit_from(&mut self, lang: Lang) {
        let Some(ed) = self.engines.get_mut(&lang).map(|e| e.take_edit()) else {
            return;
        };
        if ed.delete_before > 0 {
            for _ in 0..ed.delete_before {
                if self.pending_turn.is_empty() {
                    break;
                }
                RecentContext::pop_last_utf8_char(&mut self.pending_turn);
            }
            self.trim_cached_context_before(ed.delete_before);
        }
        if ed.recompose && ed.compose_before > 0 {
            for _ in 0..ed.compose_before {
                if self.pending_turn.is_empty() {
                    break;
                }
                RecentContext::pop_last_utf8_char(&mut self.pending_turn);
            }
            self.trim_cached_context_before(ed.compose_before);
        }
        if !ed.is_empty() {
            self.edit = ed;
        }
    }

    fn flush_pending_turn(&mut self) {
        if self.pending_turn.is_empty() {
            return;
        }
        if self.can_record_recent() {
            let now = (self.clock)();
            self.recent
                .record_turn_at(&self.scope, &self.pending_turn, now);
        }
        self.pending_turn.clear();
    }

    fn observe_commit(&mut self, committed: &str, reading: &str, record_session: bool) {
        if committed.is_empty() {
            return;
        }
        self.append_cached_context(committed);
        if !self.can_record_recent() {
            return;
        }
        let now = (self.clock)();
        if record_session {
            if self.lang == Lang::English {
                let bytes = committed.as_bytes();
                let mut i = 0;
                while i < bytes.len() {
                    while i < bytes.len() && !is_english_word_char(bytes[i]) {
                        i += 1;
                    }
                    let start = i;
                    while i < bytes.len() && is_english_word_char(bytes[i]) {
                        i += 1;
                    }
                    let word = committed[start..i].trim_matches('\'');
                    if word.len() >= 2 && has_session_word_char(word) {
                        self.recent.record_commit_at(
                            &self.scope,
                            word,
                            &word.to_ascii_lowercase(),
                            now,
                            Lang::English,
                        );
                    }
                }
            } else {
                let tok = committed.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
                if !tok.is_empty() && has_session_word_char(tok) {
                    self.recent
                        .record_commit_at(&self.scope, tok, reading, now, self.lang);
                }
            }
        }

        let bytes = committed.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\n' || bytes[i] == b'\r' {
                self.flush_pending_turn();
                while i < bytes.len() && (bytes[i] == b'\n' || bytes[i] == b'\r') {
                    i += 1;
                }
            } else {
                let start = i;
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                self.pending_turn.push_str(&committed[start..i]);
                if self.pending_turn.len() > RecentContext::MAX_TURN_BYTES_PER_SCOPE {
                    self.pending_turn = RecentContext::utf8_tail(
                        &self.pending_turn,
                        RecentContext::MAX_TURN_BYTES_PER_SCOPE,
                    );
                }
            }
        }
    }

    pub fn set_settings(&mut self, settings: Settings) {
        self.settings = settings;
        if !self.settings.learning {
            self.clear_recent_context();
        }
        let eff = self.effective_scope();
        let rc = Arc::clone(&self.recent);
        let learn = self.settings.learning && self.field_learning;
        for e in self.engines.values_mut() {
            e.set_recent_context(Some(Arc::clone(&rc)), &eff);
            e.apply_settings(&self.settings, learn);
        }
        if self.settings.languages.is_empty() {
            self.settings.languages.push(Lang::English);
        }
        let home = self.settings.languages[0];
        if !self.is_other(self.recent_other) {
            self.recent_other = if self.settings.languages.len() > 1 {
                self.settings.languages[1]
            } else {
                home
            };
        }
        if !self.is_other(self.last_other) {
            self.last_other = self.recent_other;
        }
        if !self.settings.languages.contains(&self.lang) {
            self.switch_to(home);
        }
    }

    fn switch_to(&mut self, lang: Lang) {
        if lang == self.lang {
            return;
        }
        self.shift_down = 0;
        self.caps_down = false;
        if self.settings.commit_on_switch {
            let unf = self.unfinished();
            self.commit.push_str(&unf);
            self.observe_commit(&unf, "", false);
        }
        let prev_lang = self.lang;
        if let Some(e) = self.engines.get_mut(&prev_lang) {
            e.clear();
            self.engine_context_gen.remove(&prev_lang);
        }
        self.end_latin(prev_lang);
        self.lang = lang;
        if lang != self.settings.languages[0] {
            self.last_other = lang;
            self.recent_other = lang;
            self.own_other = true;
        }
        if self.context_gen > 0
            && self.engines.contains_key(&lang)
            && self.engine_context_gen.get(&lang).copied() != Some(self.context_gen)
        {
            self.apply_context_to(lang, false);
        }
        self.notice = true;
        self.warned = false;
    }

    pub fn select_language(&mut self, lang: Lang) {
        self.switch_to(lang);
    }

    pub fn toggle_language(&mut self) {
        let home = self.settings.languages[0];
        if self.lang != home {
            self.switch_to(home);
        } else if self.last_other != home {
            self.switch_to(self.last_other);
        }
    }

    pub fn focus_app(&mut self, app: &str, preserve_shift: bool) {
        if !preserve_shift {
            self.shift_down = 0;
            self.caps_down = false;
        }
        self.swallow.clear();
        if app == self.app {
            self.focused_entry = AppLanguages {
                lang: self.lang,
                last_other: if self.own_other {
                    Some(self.last_other)
                } else {
                    None
                },
            };
            self.has_focused_entry = true;
            return;
        }
        if !self.app.is_empty() {
            self.apps.insert(
                self.app.clone(),
                AppLanguages {
                    lang: self.lang,
                    last_other: if self.own_other {
                        Some(self.last_other)
                    } else {
                        None
                    },
                },
            );
        }
        self.flush_pending_turn();
        self.app = app.to_owned();
        self.scope.clear();
        let field_reset = !preserve_shift && (self.field != Field::Text || !self.field_learning);
        if !preserve_shift {
            self.field = Field::Text;
            self.field_learning = true;
        }
        self.sync_recent_context();

        let home = self.settings.languages[0];
        let mut next = self.apps.get(app).copied().unwrap_or(AppLanguages {
            lang: home,
            last_other: None,
        });
        if !self.settings.languages.contains(&next.lang) {
            next.lang = home;
        }
        self.own_other = next.last_other.is_some_and(|l| self.is_other(l));
        self.last_other = if self.own_other {
            next.last_other.unwrap()
        } else {
            self.recent_other
        };

        if let Some(e) = self.engines.get_mut(&self.lang) {
            e.clear();
        }
        let learn = self.settings.learning && self.field_learning;
        for e in self.engines.values_mut() {
            e.sync_context("", "", false);
            let _ = e.take_edit();
            if field_reset {
                e.set_field(self.field);
                e.apply_settings(&self.settings, learn);
            }
        }
        self.reset_cached_context();
        self.edit = Edit::default();
        self.end_latin(self.lang);
        if next.lang != self.lang {
            self.lang = next.lang;
            self.warned = false;
        }
        self.focused_entry = AppLanguages {
            lang: self.lang,
            last_other: if self.own_other {
                Some(self.last_other)
            } else {
                None
            },
        };
        self.has_focused_entry = true;
    }

    pub fn rebind_app(&mut self, app: &str) {
        if app == self.app {
            return;
        }
        if !self.app.is_empty() {
            let entry = if self.has_focused_entry {
                self.focused_entry
            } else {
                AppLanguages {
                    lang: self.lang,
                    last_other: if self.own_other {
                        Some(self.last_other)
                    } else {
                        None
                    },
                }
            };
            self.apps.insert(self.app.clone(), entry);
        }
        self.flush_pending_turn();
        self.app = app.to_owned();
        self.scope.clear();
        self.sync_recent_context();

        let home = self.settings.languages[0];
        if self.lang == home {
            if let Some(saved_other) = self
                .apps
                .get(app)
                .and_then(|a| a.last_other)
                .filter(|&l| self.is_other(l))
            {
                self.own_other = true;
                self.last_other = saved_other;
            } else {
                self.own_other = false;
                self.last_other = self.recent_other;
            }
        } else if self.is_other(self.lang) {
            self.own_other = true;
            self.last_other = self.lang;
        }
        self.focused_entry = AppLanguages {
            lang: self.lang,
            last_other: if self.own_other {
                Some(self.last_other)
            } else {
                None
            },
        };
        self.has_focused_entry = true;
    }

    pub fn forget_app(&mut self, app: &str) {
        self.apps.remove(app);
        self.recent.clear_scope(app);
        let matches_focused = !app.is_empty() && app == self.app;
        if matches_focused && !self.scope.is_empty() {
            self.recent.clear_scope(&self.scope);
        }
        if app == self.scope || matches_focused {
            self.scope.clear();
            self.pending_turn.clear();
            self.sync_recent_context();
            self.invalidate_cached_context();
            let lang = self.lang;
            if self.engines.contains_key(&lang) {
                self.apply_context_to(lang, false);
            }
        }
        if app == self.app {
            self.app.clear();
            self.has_focused_entry = false;
        }
    }

    pub fn end_latin(&mut self, lang: Lang) {
        if self.latin_before_caps == Some(lang) {
            self.latin_before_caps = None;
        }
        if let Some(e) = self.engines.get_mut(&lang) {
            if e.latin() {
                e.set_latin(false);
            }
        }
    }

    pub fn cancel_shift(&mut self) {
        self.shift_down = 0;
        self.caps_down = false;
    }

    pub fn set_caps_lock(&mut self, on: bool) {
        let was_caps = self.caps_lock;
        self.caps_lock = on;
        self.caps_down = false;
        if !was_caps && on {
            let lang = self.lang;
            let cur_latin =
                is_chinese(lang) && self.engines.get_mut(&lang).is_some_and(|e| e.latin());
            self.latin_before_caps = cur_latin.then_some(lang);
        } else if was_caps && !on {
            let restore_lang = self.latin_before_caps.take();
            for l in [Lang::Chinese, Lang::Wubi] {
                let restore = restore_lang == Some(l);
                if let Some(e) = self.engines.get_mut(&l) {
                    if e.latin() != restore {
                        e.set_latin(restore);
                    }
                }
            }
        }
    }

    pub fn flush(&mut self) {
        let lang = self.lang;
        if !self.engines.contains_key(&lang) {
            return;
        }
        let pre_reading = self.capture_commit_reading(lang);
        let (committed, still_composing) = {
            let e = self.engines.get_mut(&lang).unwrap();
            e.flush();
            let c = e.take_commit();
            (c, e.composing())
        };
        self.collect_edit_from(lang);
        self.commit.push_str(&committed);
        self.observe_commit(&committed, &pre_reading, !still_composing);
    }

    pub fn flush_input(&mut self) {
        let lang = self.lang;
        if !self.engines.contains_key(&lang) {
            return;
        }
        let committed = {
            let e = self.engines.get_mut(&lang).unwrap();
            e.flush_input();
            e.take_commit()
        };
        self.collect_edit_from(lang);
        self.commit.push_str(&committed);
        self.observe_commit(&committed, "", false);
    }

    pub fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        let lang = self.lang;
        self.engine(lang)
            .map(|e| e.candidates(max))
            .unwrap_or_default()
    }

    pub fn candidate_window(&mut self, offset: i32, max_count: i32) -> (Vec<Candidate>, bool) {
        if offset < 0 || max_count <= 0 {
            return (Vec::new(), false);
        }
        let lang = self.lang;
        let Some(e) = self.engine(lang) else {
            return (Vec::new(), false);
        };
        let all = e.candidates(offset + max_count + 1);
        if (all.len() as i32) <= offset {
            return (Vec::new(), false);
        }
        let has_more = (all.len() as i32) > offset + max_count;
        let start = offset as usize;
        let end = all.len().min((offset + max_count) as usize);
        let mut out = Vec::with_capacity(end - start);
        for mut c in all.into_iter().skip(start).take(end - start) {
            if lang == Lang::Japanese && !c.comment.is_empty() && !c.comment.starts_with('[') {
                c.comment = format!("[{}]", c.comment);
            }
            out.push(c);
        }
        (out, has_more)
    }

    pub fn page_size(&mut self) -> i32 {
        let lang = self.lang;
        let ps = self
            .engine(lang)
            .map(|e| e.page_size())
            .unwrap_or(self.settings.page_size);
        if ps > 0 {
            ps
        } else {
            self.settings.page_size
        }
    }

    pub fn settle(&mut self) -> bool {
        let lang = self.lang;
        self.engine(lang).is_some_and(|e| e.settle())
    }

    pub fn highlighted(&mut self) -> i32 {
        let lang = self.lang;
        self.engine(lang).map(|e| e.highlighted()).unwrap_or(-1)
    }

    pub fn select_candidate(&mut self, index: i32) {
        let lang = self.lang;
        if !self.ensure_current() {
            return;
        }
        let pre_reading = self.capture_commit_reading(lang);
        let (committed, still_composing) = {
            let e = self.engines.get_mut(&lang).unwrap();
            e.select_at(index);
            let c = e.take_commit();
            (c, e.composing())
        };
        self.collect_edit_from(lang);
        self.commit.push_str(&committed);
        self.observe_commit(&committed, &pre_reading, !still_composing);
    }

    pub fn select_expanded_candidate(&mut self, index: i32) {
        if index < 0 {
            return;
        }
        let lang = self.lang;
        if !self.ensure_current() {
            return;
        }
        let pre_reading = self.capture_commit_reading(lang);
        let (committed, still_composing) = {
            let e = self.engines.get_mut(&lang).unwrap();
            e.select_expanded(index);
            let c = e.take_commit();
            (c, e.composing())
        };
        self.collect_edit_from(lang);
        self.commit.push_str(&committed);
        self.observe_commit(&committed, &pre_reading, !still_composing);
    }

    pub fn highlight_candidate(&mut self, index: i32) {
        if index < 0 {
            return;
        }
        let lang = self.lang;
        if let Some(e) = self.engine(lang) {
            e.highlight_at(index);
        }
    }

    pub fn set_field(&mut self, field: Field, learning: bool) {
        let prev_field = self.field;
        let field_learning = learning && field != Field::Password;
        self.field = field;
        self.field_learning = field_learning;
        if !self.can_record_recent() {
            self.pending_turn.clear();
        }
        let clear_engine_ctx = matches!(field, Field::Plain | Field::Number | Field::Phone)
            || (matches!(prev_field, Field::Plain | Field::Number | Field::Phone)
                && field == Field::Text);
        if field != Field::Text || clear_engine_ctx {
            self.invalidate_cached_context();
        }
        let eff = self.effective_scope();
        let rc = Arc::clone(&self.recent);
        let learn = self.settings.learning && self.field_learning;
        for (&lang, e) in self.engines.iter_mut() {
            // Push updated/revoked scope BEFORE set_field()/apply_settings() so engine transitions
            // never schedule LM work under a stale scope.
            e.set_recent_context(Some(Arc::clone(&rc)), &eff);
            e.set_field(field);
            e.apply_settings(&self.settings, learn);
            if clear_engine_ctx {
                e.reset_digit_separator();
                e.sync_context("", "", false);
                let _ = e.take_edit();
                self.engine_context_gen.insert(lang, self.context_gen);
            }
        }
    }

    pub fn take_edit(&mut self) -> Edit {
        let lang = self.lang;
        self.collect_edit_from(lang);
        mem::take(&mut self.edit)
    }

    pub fn move_cursor(&mut self, chars: i32) {
        let lang = self.lang;
        if let Some(e) = self.engine(lang) {
            e.move_cursor(chars);
        }
    }

    pub fn set_keys(&mut self, keys: Keys, landscape: bool) {
        self.keys = keys;
        self.landscape = landscape;
        for e in self.engines.values_mut() {
            e.set_keys(keys, landscape);
        }
    }

    pub fn syllable_prefixes(&mut self) -> Vec<String> {
        let lang = self.lang;
        self.engine(lang)
            .map(|e| e.syllable_prefixes())
            .unwrap_or_default()
    }

    pub fn select_syllable_prefix(&mut self, index: i32) -> bool {
        let lang = self.lang;
        self.engine(lang)
            .is_some_and(|e| e.select_syllable_prefix(index))
    }

    pub fn set_layout(&mut self, layout: Layout) {
        self.layout = layout;
        for e in self.engines.values_mut() {
            e.set_layout(&self.layout);
        }
    }

    pub fn set_context(&mut self, before: &str, after: &str, selection: bool) {
        self.set_context_opt(before, after, selection, true);
    }

    pub fn set_context_opt(
        &mut self,
        before: &str,
        after: &str,
        selection: bool,
        allow_flush_turn: bool,
    ) {
        if allow_flush_turn && before.is_empty() && !selection && !self.pending_turn.is_empty() {
            self.flush_pending_turn();
        }
        let (store_before, store_after, store_selection) = if self.field != Field::Text {
            ("", "", false)
        } else {
            (before, after, selection)
        };
        self.context_before.clear();
        self.context_before.push_str(store_before);
        self.context_after.clear();
        self.context_after.push_str(store_after);
        self.context_selection = store_selection;
        self.context_gen = self.context_gen.wrapping_add(1).max(1);
        let lang = self.lang;
        if self.ensure_engine(lang, false).is_none() {
            return;
        }
        self.apply_context_to(lang, true);
    }

    pub fn undo(&mut self) -> bool {
        let lang = self.lang;
        if !self.ensure_current() {
            return false;
        }
        let undone = self.engines.get_mut(&lang).unwrap().undo();
        if !undone {
            return false;
        }
        self.collect_edit_from(lang);
        let c = self.engines.get_mut(&lang).unwrap().take_commit();
        self.commit.push_str(&c);
        self.append_cached_context(&c);
        true
    }

    pub fn stop(&mut self, lang: Lang) {
        self.engines.remove(&lang);
        self.engine_context_gen.remove(&lang);
    }

    pub fn trim(&mut self) {
        for e in self.engines.values_mut() {
            e.trim();
        }
    }

    pub fn when_idle(&mut self, chore: Chore, work: impl FnOnce(&mut Core) + Send + 'static) {
        self.chores.insert(chore, Box::new(work));
    }

    pub fn run_chores(&mut self) -> bool {
        if self.chores.is_empty() {
            return false;
        }
        let now = (self.clock)();
        let mut busy = now.saturating_duration_since(self.last_key) < Self::IDLE;
        for e in self.engines.values_mut() {
            busy = busy || e.composing() || e.busy();
        }
        if busy {
            return true;
        }
        if let Some((_, work)) = self.chores.pop_first() {
            work(self);
        }
        !self.chores.is_empty()
    }

    pub fn key(&mut self, k: &Key) -> bool {
        let lang = self.lang;
        let has_engine = self.ensure_current();
        self.last_key = (self.clock)();

        if k.sym == keysym::CAPS_LOCK {
            if k.release {
                self.caps_down = false;
                return false;
            }
            self.shift_down = 0;
            if self.caps_down {
                return false;
            }
            self.caps_down = true;
            if (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) != 0 {
                return false;
            }
            let was_caps = self.caps_lock;
            self.caps_lock = (k.mods & modifier::LOCK) == 0;
            if !was_caps && self.caps_lock {
                let cur_latin =
                    is_chinese(lang) && self.engines.get_mut(&lang).is_some_and(|e| e.latin());
                self.latin_before_caps = cur_latin.then_some(lang);
            }
            let mut restore_latin = false;
            if was_caps && !self.caps_lock {
                restore_latin = self.latin_before_caps.take() == Some(lang);
            }
            if !has_engine {
                return false;
            }
            let (was_latin, taken, now_latin, committed) = {
                let e = self.engines.get_mut(&lang).unwrap();
                let wl = e.latin();
                let t = e.key(k);
                if is_chinese(lang) {
                    e.set_latin(if self.caps_lock { true } else { restore_latin });
                }
                let nl = e.latin();
                let c = e.take_commit();
                (wl, t, nl, c)
            };
            self.commit.push_str(&committed);
            self.observe_commit(&committed, "", false);
            if is_chinese(lang)
                && self.readiness() == Readiness::Ready
                && (self.caps_lock != was_caps || now_latin != was_latin)
            {
                self.notice = true;
            }
            return taken;
        }

        self.caps_down = false;
        if !k.release {
            let was_caps = self.caps_lock;
            self.caps_lock = (k.mods & modifier::LOCK) != 0;
            if !was_caps && self.caps_lock {
                let cur_latin =
                    is_chinese(lang) && self.engines.get_mut(&lang).is_some_and(|e| e.latin());
                self.latin_before_caps = cur_latin.then_some(lang);
            } else if was_caps && !self.caps_lock {
                let restore_lang = self.latin_before_caps.take();
                if is_chinese(lang) {
                    let restore = restore_lang == Some(lang);
                    if let Some(e) = self.engines.get_mut(&lang) {
                        e.set_latin(restore);
                    }
                }
            }
        }

        if k.release {
            let mut swallow_pos = self.swallow.iter().position(|&s| s == k.sym);
            if swallow_pos.is_none() && (k.sym == keysym::UPPER_F || k.sym == keysym::LOWER_F) {
                let other = if k.sym == keysym::UPPER_F {
                    keysym::LOWER_F
                } else {
                    keysym::UPPER_F
                };
                swallow_pos = self.swallow.iter().position(|&s| s == other);
            }
            if let Some(pos) = swallow_pos {
                self.swallow.remove(pos);
                return true;
            }
            if is_shift(k.sym) {
                let armed = mem::replace(&mut self.shift_down, 0);
                let elapsed = (self.clock)().saturating_duration_since(self.shift_at);
                if armed == k.sym
                    && has_engine
                    && (k.mods & CANCEL_SHIFT_MODS) == 0
                    && !(is_chinese(lang) && (self.caps_lock || (k.mods & modifier::LOCK) != 0))
                    && elapsed <= SHIFT_TAP_LIMIT
                {
                    let switches = self
                        .engines
                        .get_mut(&lang)
                        .unwrap()
                        .shift_tap_switches(k.sym);
                    if switches {
                        let committed = {
                            let e = self.engines.get_mut(&lang).unwrap();
                            let next_latin = !e.latin();
                            e.set_latin(next_latin);
                            e.take_commit()
                        };
                        self.commit.push_str(&committed);
                        self.observe_commit(&committed, "", false);
                        self.notice = is_chinese(lang);
                        return true;
                    }
                }
                return false;
            }
        } else if is_shift(k.sym) {
            if (k.mods & CANCEL_SHIFT_MODS) != 0 {
                self.shift_down = 0;
            } else if self.shift_down == k.sym {
                // Auto-repeat of held Shift: preserve shift_at (#778).
            } else if self.shift_down != 0 {
                self.shift_down = 0; // both Shift keys pressed together
            } else {
                self.shift_down = k.sym;
                self.shift_at = (self.clock)();
            }
        } else {
            self.shift_down = 0;
        }

        let chord = k.mods & (modifier::SHIFT | modifier::CTRL | modifier::ALT | modifier::SUPER);
        if !k.release {
            if k.sym == keysym::SPACE && (k.mods & modifier::SUPER) != 0 {
                if k.repeat {
                    return true;
                }
                self.toggle_language();
                if !self.swallow.contains(&k.sym) {
                    self.swallow.push(k.sym);
                }
                return true;
            }
            // 简/繁 at any time, also in Chinese's English mode (#36).
            if is_chinese(lang)
                && has_engine
                && (k.sym == keysym::UPPER_F || k.sym == keysym::LOWER_F)
                && chord == (modifier::CTRL | modifier::SHIFT)
            {
                if k.repeat {
                    return true;
                }
                let next_alt = !self.engines.get_mut(&lang).unwrap().alternate();
                self.set_alternate(next_alt);
                if !self.swallow.contains(&k.sym) {
                    self.swallow.push(k.sym);
                }
                return true;
            }
            // あ ⇄ ア before typing; English letters stay English.
            if lang == Lang::Japanese
                && has_engine
                && k.sym == keysym::GRAVE
                && chord == modifier::ALT
            {
                let can_toggle = {
                    let e = self.engines.get_mut(&lang).unwrap();
                    !e.latin() && !e.composing()
                };
                if can_toggle {
                    if k.repeat {
                        return true;
                    }
                    let next_alt = !self.engines.get_mut(&lang).unwrap().alternate();
                    self.set_alternate(next_alt);
                    if !self.swallow.contains(&k.sym) {
                        self.swallow.push(k.sym);
                    }
                    return true;
                }
            }
        }

        if !has_engine || is_modifier(k.sym) {
            if !has_engine && !k.release && !is_modifier(k.sym) {
                let plain = (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
                if plain && k.sym == keysym::BACK_SPACE {
                    self.apply_cached_context_backspace();
                } else if plain && (0x20..0x7f).contains(&k.sym) {
                    let ch = k.sym as u8 as char;
                    let mut buf = [0u8; 4];
                    self.append_cached_context(ch.encode_utf8(&mut buf));
                }
            }
            return false;
        }

        // A typed key while the language isn't ready goes to the app as typed; the popup says why, once (#275).
        if !k.release && (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0 {
            let r = self.readiness();
            if r == Readiness::Ready {
                self.warned = false;
            } else if !mem::replace(&mut self.warned, true) {
                self.not_ready = r;
                self.notice = true;
            }
        }

        let pre_reading = self.capture_commit_reading(lang);
        let (was_latin, was_composing, taken, now_latin, now_composing, committed) = {
            let e = self.engines.get_mut(&lang).unwrap();
            let wl = e.latin();
            let wc = e.composing();
            let t = e.key(k);
            let nl = e.latin();
            let nc = e.composing();
            let c = e.take_commit();
            (wl, wc, t, nl, nc, c)
        };
        self.collect_edit_from(lang);
        self.commit.push_str(&committed);
        self.observe_commit(&committed, &pre_reading, !now_composing);

        if !k.release && !taken && !is_modifier(k.sym) {
            let plain = (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0;
            if plain && (k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER) {
                self.flush_pending_turn();
            } else if !was_composing {
                if plain && k.sym == keysym::BACK_SPACE {
                    RecentContext::pop_last_utf8_char(&mut self.pending_turn);
                    self.apply_cached_context_backspace();
                } else if plain && (0x20..0x7f).contains(&k.sym) {
                    let ch = k.sym as u8 as char;
                    let mut buf = [0u8; 4];
                    self.append_cached_context(ch.encode_utf8(&mut buf));
                    if self.can_record_recent() {
                        self.pending_turn.push(ch);
                        if self.pending_turn.len() > RecentContext::MAX_TURN_BYTES_PER_SCOPE {
                            self.pending_turn = RecentContext::utf8_tail(
                                &self.pending_turn,
                                RecentContext::MAX_TURN_BYTES_PER_SCOPE,
                            );
                        }
                    }
                } else {
                    self.pending_turn.clear();
                }
            }
        }

        if now_latin != was_latin && is_chinese(lang) {
            self.notice = true;
        }
        taken
    }

    pub fn take_notice(&mut self, compact: bool) -> String {
        if !mem::replace(&mut self.notice, false) {
            return String::new();
        }
        let r = mem::replace(&mut self.not_ready, Readiness::Ready);
        if r != Readiness::Ready {
            return not_ready_notice(self.lang, r, self.ui);
        }
        let lang = self.lang;
        let both_chinese = self.both_chinese_enabled();
        let has_engine = self.ensure_current();
        let name = if compact {
            match lang {
                Lang::English => "en",
                Lang::Japanese => "あ",
                Lang::Chinese => {
                    if both_chinese {
                        "拼"
                    } else {
                        "中"
                    }
                }
                Lang::Wubi => {
                    if both_chinese {
                        "五"
                    } else {
                        "中"
                    }
                }
            }
        } else {
            lang_name(lang)
        };
        let mut sub_mode: Option<&Words> = None;
        if has_engine {
            let (e_latin, e_alt) = {
                let e = self.engines.get_mut(&lang).unwrap();
                (e.latin(), e.alternate())
            };
            if is_chinese(lang) && (e_latin || self.caps_lock) {
                if compact {
                    return if self.caps_lock { "ABC" } else { "abc" }.to_owned();
                }
                sub_mode = Some(&ZH_LATIN);
            } else if lang == Lang::Japanese {
                sub_mode = Some(if e_latin {
                    &JA_LATIN
                } else if e_alt {
                    &KATAKANA
                } else {
                    &HIRAGANA
                });
            }
        }
        let Some(sub) = sub_mode else {
            return name.to_owned();
        };
        if self.ui == Lang::English {
            format!("{name} ({})", sub.en)
        } else {
            format!("{name}（{}）", sub.in_lang(self.ui))
        }
    }

    pub fn take_commit(&mut self) -> String {
        mem::take(&mut self.commit)
    }

    pub fn preedit(&mut self) -> Preedit {
        let lang = self.lang;
        self.engine(lang).map(|e| e.preedit()).unwrap_or_default()
    }

    pub fn page(&mut self) -> Page {
        let lang = self.lang;
        self.engine(lang).map(|e| e.page()).unwrap_or_default()
    }

    pub fn aux(&mut self) -> String {
        let lang = self.lang;
        self.engine(lang).map(|e| e.aux()).unwrap_or_default()
    }

    pub fn select(&mut self, index_on_page: i32) {
        let lang = self.lang;
        if !self.ensure_current() {
            return;
        }
        let pre_reading = self.capture_commit_reading(lang);
        let (committed, still_composing) = {
            let e = self.engines.get_mut(&lang).unwrap();
            e.select(index_on_page);
            let c = e.take_commit();
            (c, e.composing())
        };
        self.collect_edit_from(lang);
        self.commit.push_str(&committed);
        self.observe_commit(&committed, &pre_reading, !still_composing);
    }

    pub fn change_page(&mut self, next: bool) {
        let lang = self.lang;
        if let Some(e) = self.engine(lang) {
            e.change_page(next);
        }
    }

    pub fn focus_out(&mut self) {
        let unf = self.unfinished();
        self.commit.push_str(&unf);
        self.observe_commit(&unf, "", false);
        self.flush_pending_turn();
        self.clear();
        self.invalidate_cached_context();
        let lang = self.lang;
        if self.engines.contains_key(&lang) {
            self.apply_context_to(lang, false);
        }
    }

    pub fn unfinished(&mut self) -> String {
        let lang = self.lang;
        self.engines
            .get_mut(&lang)
            .map(|e| e.unfinished())
            .unwrap_or_default()
    }

    pub fn clear(&mut self) {
        self.flush_pending_turn();
        self.shift_down = 0;
        self.caps_down = false;
        self.swallow.clear();
        if let Some(e) = self.engines.get_mut(&self.lang) {
            e.clear();
            self.engine_context_gen.remove(&self.lang);
        }
    }

    pub fn latin(&mut self) -> bool {
        let lang = self.lang;
        let caps = self.caps_lock;
        self.engine(lang)
            .is_some_and(|e| e.latin() || (is_chinese(lang) && caps))
    }

    pub fn alternate(&mut self) -> bool {
        let lang = self.lang;
        self.engine(lang).is_some_and(|e| e.alternate())
    }

    pub fn set_alternate(&mut self, on: bool) {
        let lang = self.lang;
        if !self.ensure_current() {
            return;
        }
        let committed = {
            let e = self.engines.get_mut(&lang).unwrap();
            e.set_alternate(on);
            e.take_commit()
        };
        if is_chinese(lang) {
            let other = if lang == Lang::Chinese {
                Lang::Wubi
            } else {
                Lang::Chinese
            };
            if let Some(other_eng) = self.engines.get_mut(&other) {
                other_eng.set_alternate(on);
            }
            self.settings.traditional = Some(on);
        }
        self.commit.push_str(&committed);
        self.observe_commit(&committed, "", false);
    }

    pub fn readiness(&mut self) -> Readiness {
        let lang = self.lang;
        let _ = self.ensure_current();
        readiness_of(self.engines.get_mut(&lang))
    }

    pub fn icon(&mut self) -> String {
        let lang = self.lang;
        let _ = self.ensure_current();
        self.icon_with_engine(lang)
    }

    /// Another language's icon, read-only (does not start an unstarted engine, #275).
    pub fn icon_for(&mut self, lang: Lang) -> String {
        self.icon_with_engine(lang)
    }

    fn icon_with_engine(&mut self, lang: Lang) -> String {
        let both_chinese = self.both_chinese_enabled();
        let r = readiness_of(self.engines.get_mut(&lang));
        if r != Readiness::Ready {
            return not_ready_icon_for(lang, r, both_chinese);
        }
        let (e_latin, e_alt) = self
            .engines
            .get_mut(&lang)
            .map(|e| (e.latin(), e.alternate()))
            .unwrap_or((false, false));
        match lang {
            Lang::Chinese => {
                if self.caps_lock {
                    "zh-caps"
                } else if e_latin {
                    "zh-a"
                } else if both_chinese {
                    "py"
                } else {
                    "zh"
                }
            }
            Lang::Wubi => {
                if self.caps_lock {
                    "wb-caps"
                } else if e_latin {
                    "wb-a"
                } else if both_chinese {
                    "wb"
                } else {
                    "zh"
                }
            }
            Lang::Japanese => {
                if e_latin {
                    if self.caps_lock {
                        "ja-caps"
                    } else {
                        "ja-a"
                    }
                } else if e_alt {
                    "kata"
                } else {
                    "hira"
                }
            }
            Lang::English => "en",
        }
        .to_owned()
    }

    pub fn menu(&mut self) -> Vec<MenuItem> {
        let both_chinese = self.both_chinese_enabled();
        let mut items = Vec::new();
        for &l in &self.settings.languages {
            let icon = match l {
                Lang::Chinese => {
                    if both_chinese {
                        "py"
                    } else {
                        "zh"
                    }
                }
                Lang::Wubi => {
                    if both_chinese {
                        "wb"
                    } else {
                        "zh"
                    }
                }
                Lang::Japanese => "hira",
                Lang::English => "en",
            };
            items.push(MenuItem::language(l, lang_name(l), icon, l == self.lang));
        }
        items.push(MenuItem::separator());
        let label = match self.lang {
            Lang::Chinese | Lang::Wubi => {
                if self.alternate() {
                    Some("繁 → 简\tCtrl+Shift+F")
                } else {
                    Some("简 → 繁\tCtrl+Shift+F")
                }
            }
            Lang::Japanese => {
                if self.alternate() {
                    Some("ア → あ\tAlt+`")
                } else {
                    Some("あ → ア\tAlt+`")
                }
            }
            Lang::English => None,
        };
        if let Some(label) = label {
            items.push(MenuItem::switch(label));
            items.push(MenuItem::separator());
        }
        items
    }

    pub fn activate(&mut self, item: &MenuItem) {
        match item.kind {
            MenuItemKind::Language => self.select_language(item.lang),
            MenuItemKind::Switch => {
                let next = !self.alternate();
                self.set_alternate(next);
            }
            MenuItemKind::Separator => {}
        }
    }
}
