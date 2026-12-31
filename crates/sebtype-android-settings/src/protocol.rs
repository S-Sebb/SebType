//! Typed JSON protocol between Kotlin `SettingsBridge` (`:settings` process) and Rust `UiState`.

use sebtype_client::update as client_update;
use sebtype_ui::i18n::Locale;
use sebtype_ui::model::{
    AndroidPrefKey, AndroidPrefValue, AndroidPrefs, AppMode, CreditItem, EnWordItem, FuzzyItem,
    ImportKind, JaWordItem, LangId, LangItem, Msg, NoteLine, NoteSpan, Page, ReleaseNoteEntry,
    SubPage, SyncCheck, SyncStatus, UiEvent, UiState, UpdateStatus, ZhWordItem,
};
use serde::{Deserialize, Serialize, Serializer};

fn serialize_android_pref_key<S: Serializer>(
    key: &AndroidPrefKey,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(key.as_str())
}

fn serialize_lang_id<S: Serializer>(lang: &LangId, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(lang.as_str())
}

/// Which flow requested a live sync-login verification (`"login"` or `"setup"` on the wire).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncCheckTarget {
    Login,
    Setup,
}

impl SyncCheckTarget {
    pub fn from_wire(s: &str) -> Self {
        match s {
            "setup" => Self::Setup,
            _ => Self::Login,
        }
    }
}

/// Typed navigation target received from Kotlin `nativeOpenPage` / `InitConfigDto.open_page`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenPageTarget {
    Setup,
    Home,
    Languages,
    Fuzzy,
    Words(LangId),
    Keyboard,
    Privacy,
    Sync,
    About,
    Tips,
    Credits,
}

impl OpenPageTarget {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "setup" => Some(Self::Setup),
            "home" => Some(Self::Home),
            "languages" => Some(Self::Languages),
            "fuzzy" => Some(Self::Fuzzy),
            "words/en" => Some(Self::Words(LangId::En)),
            "words/zh" => Some(Self::Words(LangId::Zh)),
            "words/ja" => Some(Self::Words(LangId::Ja)),
            "keyboard" => Some(Self::Keyboard),
            "privacy" => Some(Self::Privacy),
            "sync" | "backup" => Some(Self::Sync),
            "about" => Some(Self::About),
            "tips" => Some(Self::Tips),
            "credits" => Some(Self::Credits),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct InitConfigDto {
    pub mode: String, // "settings" | "setup" | "import"
    pub locale: String,
    pub version: String,
    pub updates_enabled: bool,
    pub open_page: Option<String>,
    pub import_file_name: Option<String>,
    pub credits_tsv: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct AndroidPrefsDto {
    pub quick_switch: bool,
    pub en_layout_9key: bool,
    pub zh_layout_9key: bool,
    pub autocorrect: bool,
    pub capitalise: bool,
    pub double_space_period: bool,
    pub emoji_suggestions: bool,
    pub number_row: bool,
    pub show_hints: bool,
    pub long_press_ms: i32,
    pub key_popup: bool,
    pub vibrate: bool,
    pub vibrate_strength: i32,
    pub sound: bool,
    pub incognito: bool,
    pub clipboard_history: bool,
    pub export_clipboard: bool,
}

impl From<&AndroidPrefs> for AndroidPrefsDto {
    fn from(p: &AndroidPrefs) -> Self {
        Self {
            quick_switch: p.quick_switch,
            en_layout_9key: p.en_layout_9key,
            zh_layout_9key: p.zh_layout_9key,
            autocorrect: p.autocorrect,
            capitalise: p.capitalise,
            double_space_period: p.double_space_period,
            emoji_suggestions: p.emoji_suggestions,
            number_row: p.number_row,
            show_hints: p.show_hints,
            long_press_ms: p.long_press_ms,
            key_popup: p.key_popup,
            vibrate: p.vibrate,
            vibrate_strength: p.vibrate_strength,
            sound: p.sound,
            incognito: p.incognito,
            clipboard_history: p.clipboard_history,
            export_clipboard: p.export_clipboard,
        }
    }
}

impl From<AndroidPrefsDto> for AndroidPrefs {
    fn from(d: AndroidPrefsDto) -> Self {
        Self {
            quick_switch: d.quick_switch,
            en_layout_9key: d.en_layout_9key,
            zh_layout_9key: d.zh_layout_9key,
            autocorrect: d.autocorrect,
            capitalise: d.capitalise,
            double_space_period: d.double_space_period,
            emoji_suggestions: d.emoji_suggestions,
            number_row: d.number_row,
            show_hints: d.show_hints,
            long_press_ms: d.long_press_ms.clamp(100, 700),
            key_popup: d.key_popup,
            vibrate: d.vibrate,
            vibrate_strength: d.vibrate_strength.clamp(10, 100),
            sound: d.sound,
            incognito: d.incognito,
            clipboard_history: d.clipboard_history,
            export_clipboard: d.export_clipboard,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct LangDto {
    pub id: String,
    pub on: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct FuzzyDto {
    pub label: String,
    pub on: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ZhWordDto {
    pub word: String,
    pub code: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct JaWordDto {
    pub reading: String,
    pub word: String,
    pub pos: usize,
    pub raw_pos: Option<i32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SyncSnapshotDto {
    pub on: bool,
    pub status: String, // "off" | "not_yet" | "syncing" | "synced" | "offline" | "login_failed"
    pub at: String,
    pub server: String,
    pub user: String,
    pub check: String, // "none" | "checking" | "connected" | "login_failed" | "unreachable" | "not_sebtype" | "tls"
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct UpdateSnapshotDto {
    pub enabled: bool,
    pub auto: bool,
    pub status: String, // "none" | "checking" | "up_to_date" | "available" | "offline" | "downloading" | "installing" | "failed"
    pub needs_permission: bool,
    pub version: String,
    pub progress: f32,
    pub progress_text: String,
    pub error: String,
    pub notes_markdown: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ImportSnapshotDto {
    pub file_name: String,
    pub loading: bool,
    pub importing: bool,
    pub kind: Option<String>, // "backup" | "rime_word_list" | "rime_learned_words" | "mozc_dictionary" | "english_words"
    pub language: String,
}

/// Partial or full snapshot pushed from Kotlin `SettingsBridge` into `UiState`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SettingsSnapshotDto {
    pub mode: Option<String>,
    pub locale: Option<String>,
    pub version: Option<String>,
    pub langs: Option<Vec<LangDto>>,
    pub zh_traditional: Option<bool>,
    pub zh_full_punct: Option<bool>,
    pub zh_emoji: Option<bool>,
    pub wubi_pinyin_fallback: Option<bool>,
    pub wubi_dynamic_freq: Option<bool>,
    pub fuzzy: Option<Vec<FuzzyDto>>,
    pub ja_half_space: Option<bool>,
    pub learn: Option<bool>,
    pub android: Option<AndroidPrefsDto>,
    pub en_words: Option<Vec<String>>,
    pub zh_words: Option<Vec<ZhWordDto>>,
    pub ja_words: Option<Vec<JaWordDto>>,
    pub sync: Option<SyncSnapshotDto>,
    pub update: Option<UpdateSnapshotDto>,
    pub setup_enabled: Option<bool>,
    pub setup_chosen: Option<bool>,
    pub import: Option<ImportSnapshotDto>,
}

/// Outbound command emitted from Rust `UiEvent` to Kotlin `SettingsBridge.onRustAction(json)`.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostAction {
    OpenedSyncPage,
    OpenedAboutPage {
        auto_fetch_releases: bool,
    },
    SetLanguages {
        order: Vec<String>,
    },
    SetZhSettings {
        traditional: bool,
        full_punct: bool,
        emoji: bool,
        wubi_pinyin_fallback: bool,
        wubi_dynamic_freq: bool,
    },
    SetFuzzy {
        mask: u32,
    },
    SetJaSettings {
        half_space: bool,
    },
    SetLearn {
        on: bool,
    },
    SetAndroidPref {
        #[serde(serialize_with = "serialize_android_pref_key")]
        key: AndroidPrefKey,
        #[serde(skip_serializing_if = "Option::is_none")]
        bool_val: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        int_val: Option<i32>,
    },
    LoadWords {
        #[serde(serialize_with = "serialize_lang_id")]
        language: LangId,
    },
    OpenKeyboardModes,
    AddEnWord {
        word: String,
    },
    EditEnWord {
        old_word: String,
        word: String,
    },
    RemoveEnWord {
        old_word: String,
    },
    AddZhWord {
        word: String,
        code: String,
    },
    EditZhWord {
        old_word: String,
        old_code: String,
        word: String,
        code: String,
    },
    RemoveZhWord {
        old_word: String,
        old_code: String,
    },
    AddJaWord {
        reading: String,
        word: String,
        pos: usize,
    },
    EditJaWord {
        old_reading: String,
        old_word: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        old_raw_pos: Option<i32>,
        reading: String,
        word: String,
        pos: usize,
        pos_changed: bool,
    },
    RemoveJaWord {
        old_reading: String,
        old_word: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        old_raw_pos: Option<i32>,
    },
    ImportJaDictFile,
    Forget {
        #[serde(serialize_with = "serialize_lang_id")]
        language: LangId,
    },
    SyncToggled {
        on: bool,
    },
    SaveLogin {
        server: String,
        user: String,
        password: String,
    },
    CheckLogin {
        server: String,
        user: String,
        password: String,
        target: SyncCheckTarget,
        check_gen: u64,
    },
    CheckConnection,
    DeleteOnServer,
    ExportSettings {
        include_clipboard: bool,
    },
    ImportSettings,
    OpenHelp,
    OpenUrl {
        url: String,
    },
    LoadLicense {
        index: usize,
        files: Vec<String>,
    },
    UpdateAutoChanged {
        auto: bool,
    },
    CheckUpdates,
    InstallUpdate,
    LoadMoreReleases {
        page: u32,
    },
    SetupEnableKeyboard,
    SetupChooseKeyboard,
    SetupFinish,
    ImportConfirm,
    ImportCancel,
}

pub fn parse_mode(s: &str) -> AppMode {
    match s {
        "setup" => AppMode::Setup,
        "import" => AppMode::Import,
        _ => AppMode::Configurator,
    }
}

pub fn parse_sync_status(s: &str) -> SyncStatus {
    match s {
        "not_yet" => SyncStatus::NotYet,
        "syncing" => SyncStatus::Syncing,
        "synced" => SyncStatus::Synced,
        "offline" => SyncStatus::Offline,
        "login_failed" => SyncStatus::LoginFailed,
        _ => SyncStatus::Off,
    }
}

pub fn parse_sync_check(s: &str) -> SyncCheck {
    match s {
        "checking" => SyncCheck::Checking,
        "connected" => SyncCheck::Connected,
        "login_failed" => SyncCheck::LoginFailed,
        "unreachable" => SyncCheck::Unreachable,
        "not_sebtype" => SyncCheck::NotSebType,
        "tls" => SyncCheck::Tls,
        _ => SyncCheck::None,
    }
}

pub fn parse_update_status(s: &str) -> UpdateStatus {
    match s {
        "checking" => UpdateStatus::Checking,
        "up_to_date" => UpdateStatus::UpToDate,
        "available" => UpdateStatus::Available,
        "offline" => UpdateStatus::Offline,
        "downloading" => UpdateStatus::Downloading,
        "installing" => UpdateStatus::Installing,
        "installed" => UpdateStatus::Installed,
        "failed" => UpdateStatus::Failed,
        _ => UpdateStatus::None,
    }
}

pub fn parse_import_kind(s: &str) -> Option<ImportKind> {
    match s {
        "backup" => Some(ImportKind::Backup),
        "rime_word_list" => Some(ImportKind::RimeWordList),
        "rime_learned_words" => Some(ImportKind::RimeLearnedWords),
        "mozc_dictionary" => Some(ImportKind::MozcDictionary),
        "english_words" => Some(ImportKind::EnglishWords),
        _ => None,
    }
}

pub fn parse_msg(s: &str) -> Msg {
    match s {
        "applied" => Msg::Applied,
        "zh_redeployed" => Msg::ZhRedeployed,
        "ja_next_time" => Msg::JaNextTime,
        "saved_zh" => Msg::SavedZh,
        "saved_ja" => Msg::SavedJa,
        "deleted_zh" => Msg::DeletedZh,
        "deleted" => Msg::Deleted,
        "nothing_learned" => Msg::NothingLearned,
        "forgotten" => Msg::Forgotten,
        "exported" => Msg::Exported,
        "imported" => Msg::Imported,
        "not_a_backup" => Msg::NotABackup,
        "pinyin_letters_only" => Msg::PinyinLettersOnly,
        "reading_hiragana_only" => Msg::ReadingHiraganaOnly,
        "words_changed" => Msg::WordsChanged,
        "word_gone" => Msg::WordGone,
        "failed" => Msg::Failed,
        "sync_deleted" => Msg::SyncDeleted,
        "sync_delete_failed" => Msg::SyncDeleteFailed,
        _ => Msg::None,
    }
}

pub fn parse_credits_tsv(tsv: &str) -> Vec<CreditItem> {
    tsv.lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .filter_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 3 {
                return None;
            }
            let files = cols
                .get(3)
                .map(|f| {
                    f.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            Some(CreditItem {
                name: cols[0].trim().to_owned(),
                license: cols[1].trim().to_owned(),
                url: cols[2].trim().to_owned(),
                files,
            })
        })
        .collect()
}

pub fn convert_notes(markdown: &str) -> Vec<NoteLine> {
    client_update::parse_notes(markdown)
        .into_iter()
        .map(|line| match line {
            client_update::NoteLine::Heading(h) => NoteLine::Heading(h),
            client_update::NoteLine::Bullet(spans) => NoteLine::Bullet(
                spans
                    .into_iter()
                    .map(|s| NoteSpan {
                        text: s.text,
                        bold: s.bold,
                    })
                    .collect(),
            ),
            client_update::NoteLine::Text(spans) => NoteLine::Text(
                spans
                    .into_iter()
                    .map(|s| NoteSpan {
                        text: s.text,
                        bold: s.bold,
                    })
                    .collect(),
            ),
        })
        .collect()
}

pub fn apply_releases_page(state: &mut UiState, page: u32, raw_json: &str) -> Result<(), String> {
    let (entries, raw_count) = client_update::parse_releases_page(raw_json.as_bytes())?;
    state.releases_loading = false;
    state.releases_error.clear();
    if page <= 1 {
        state.release_history.clear();
    }
    state.releases_page = page;
    state.releases_has_more = raw_count >= 10;
    for entry in entries {
        if state
            .release_history
            .iter()
            .any(|existing| existing.version == entry.version)
        {
            continue;
        }
        let lines = convert_notes(&entry.notes);
        if !lines.is_empty() {
            state.release_history.push(ReleaseNoteEntry {
                version: entry.version,
                lines,
            });
        }
    }
    Ok(())
}

pub fn apply_init_config(state: &mut UiState, cfg: InitConfigDto) {
    state.mode = parse_mode(&cfg.mode);
    if !cfg.locale.is_empty() {
        state.locale = Locale::from_tag(&cfg.locale);
    }
    if !cfg.version.is_empty() {
        state.version = cfg.version.clone();
        state.update_installed = cfg.version;
    }
    state.system = "Android".into();
    state.updates_enabled = cfg.updates_enabled;
    if let Some(name) = cfg.import_file_name {
        state.import.file_name = name;
        state.import.loading = true;
    }
    if let Some(tsv) = cfg.credits_tsv {
        state.credits = parse_credits_tsv(&tsv);
    }
    if let Some(page) = cfg.open_page {
        apply_open_page(state, &page);
    }
}

pub fn apply_open_page(state: &mut UiState, target: &str) {
    let Some(page) = OpenPageTarget::parse(target) else {
        return;
    };
    match page {
        OpenPageTarget::Setup => {
            state.mode = AppMode::Setup;
            state.sub = SubPage::None;
        }
        OpenPageTarget::Home => {
            state.mode = AppMode::Configurator;
            state.narrow_page_open = false;
            state.sub = SubPage::None;
        }
        OpenPageTarget::Languages => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Languages);
        }
        OpenPageTarget::Fuzzy => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Languages);
            state.open_sub(SubPage::FuzzyPinyin);
        }
        OpenPageTarget::Words(lang) => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Languages);
            match lang {
                LangId::En => state.open_sub(SubPage::EnWords),
                LangId::Zh | LangId::Wb => state.open_sub(SubPage::ZhWords),
                LangId::Ja => state.open_sub(SubPage::JaWords),
            }
        }
        OpenPageTarget::Keyboard => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Keyboard);
        }
        OpenPageTarget::Privacy => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Privacy);
        }
        OpenPageTarget::Sync => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Sync);
        }
        OpenPageTarget::About => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::About);
        }
        OpenPageTarget::Tips => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::About);
            state.open_sub(SubPage::Tips);
        }
        OpenPageTarget::Credits => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::About);
            state.open_sub(SubPage::Credits);
        }
    }
}

pub fn apply_snapshot(state: &mut UiState, snap: SettingsSnapshotDto) {
    if let Some(m) = snap.mode {
        state.mode = parse_mode(&m);
    }
    if let Some(loc) = snap.locale
        && !loc.is_empty()
    {
        state.locale = Locale::from_tag(&loc);
    }
    if let Some(ver) = snap.version
        && !ver.is_empty()
    {
        state.version = ver.clone();
        state.update_installed = ver;
    }
    if let Some(langs) = snap.langs
        && !langs.is_empty()
    {
        state.langs = langs
            .into_iter()
            .map(|l| LangItem { id: l.id, on: l.on })
            .collect();
        state.langs_ready = true;
    }
    if let Some(v) = snap.zh_traditional {
        state.zh_traditional = v;
    }
    if let Some(v) = snap.zh_full_punct {
        state.zh_full_punct = v;
    }
    if let Some(v) = snap.zh_emoji {
        state.zh_emoji = v;
    }
    if let Some(v) = snap.wubi_pinyin_fallback {
        state.wubi_pinyin_fallback = v;
    }
    if let Some(v) = snap.wubi_dynamic_freq {
        state.wubi_dynamic_freq = v;
    }
    if let Some(fuzzy) = snap.fuzzy {
        state.fuzzy = fuzzy
            .into_iter()
            .map(|f| FuzzyItem {
                label: f.label,
                on: f.on,
            })
            .collect();
    }
    if let Some(v) = snap.ja_half_space {
        state.ja_half_space = v;
    }
    if let Some(v) = snap.learn {
        state.learn = v;
    }
    if let Some(a) = snap.android {
        let keep_export_clip = state.android.export_clipboard;
        state.android = a.into();
        // Keep the user's in-session checkbox toggle for clipboard export unless explicitly changed.
        if !state.android.export_clipboard {
            state.android.export_clipboard = keep_export_clip;
        }
        state.settings_ready = true;
    }
    if let Some(en) = snap.en_words {
        state.en_words = en.into_iter().map(|word| EnWordItem { word }).collect();
    }
    if let Some(zh) = snap.zh_words {
        state.zh_words = zh
            .into_iter()
            .map(|w| ZhWordItem {
                word: w.word,
                code: w.code,
            })
            .collect();
    }
    if let Some(ja) = snap.ja_words {
        state.ja_words = ja
            .into_iter()
            .map(|w| JaWordItem {
                reading: w.reading,
                word: w.word,
                pos: w.pos,
                raw_pos: w.raw_pos,
            })
            .collect();
    }
    if let Some(sync) = snap.sync {
        state.sync_on = sync.on;
        state.sync_status = parse_sync_status(&sync.status);
        state.sync_at = sync.at;
        state.sync_server = sync.server;
        state.sync_user = sync.user;
        state.sync_check = parse_sync_check(&sync.check);
    }
    if let Some(upd) = snap.update {
        state.updates_enabled = upd.enabled;
        state.update_auto = upd.auto;
        state.update_status = parse_update_status(&upd.status);
        state.update_needs_permission = upd.needs_permission;
        state.update_version = upd.version;
        state.update_progress = upd.progress.clamp(0.0, 1.0);
        state.update_progress_text = upd.progress_text;
        state.update_error = upd.error;
        if let Some(md) = upd.notes_markdown {
            state.update_notes = convert_notes(&md);
        } else if state.update_version.is_empty() {
            state.update_notes.clear();
        }
    }
    if let Some(en) = snap.setup_enabled {
        state.setup.android_enabled = en;
    }
    if let Some(ch) = snap.setup_chosen {
        state.setup.android_chosen = ch;
    }
    if let Some(imp) = snap.import {
        state.import.file_name = imp.file_name;
        state.import.loading = imp.loading;
        state.import.importing = imp.importing;
        state.import.kind = imp.kind.as_deref().and_then(parse_import_kind);
        state.import.language = imp.language;
    }
}

/// Converts a `UiEvent` emitted by `sebtype-ui` into a `HostAction` (applying local optimistic
/// state adjustments like clearing input fields or validating pinyin/hiragana first).
pub fn map_ui_event(state: &mut UiState, ev: UiEvent) -> Option<HostAction> {
    match ev {
        UiEvent::OpenedSyncPage => Some(HostAction::OpenedSyncPage),
        UiEvent::OpenedAboutPage => {
            let auto_fetch = state.updates_enabled
                && state.update_auto
                && state.releases_page == 0
                && !state.releases_loading;
            if auto_fetch {
                state.releases_loading = true;
            }
            Some(HostAction::OpenedAboutPage {
                auto_fetch_releases: auto_fetch,
            })
        }
        UiEvent::SetLang { .. } | UiEvent::MoveLang { .. } => {
            let order: Vec<String> = state
                .langs
                .iter()
                .filter(|l| l.on)
                .map(|l| l.id.clone())
                .collect();
            Some(HostAction::SetLanguages { order })
        }
        UiEvent::ZhChanged => Some(HostAction::SetZhSettings {
            traditional: state.zh_traditional,
            full_punct: state.zh_full_punct,
            emoji: state.zh_emoji,
            wubi_pinyin_fallback: state.wubi_pinyin_fallback,
            wubi_dynamic_freq: state.wubi_dynamic_freq,
        }),
        UiEvent::FuzzyChanged { .. } => {
            let mut mask = 0u32;
            for (i, item) in state.fuzzy.iter().enumerate() {
                if item.on && i < 32 {
                    mask |= 1u32 << i;
                }
            }
            Some(HostAction::SetFuzzy { mask })
        }
        UiEvent::JaChanged => Some(HostAction::SetJaSettings {
            half_space: state.ja_half_space,
        }),
        UiEvent::LearnChanged => Some(HostAction::SetLearn { on: state.learn }),
        UiEvent::SetAndroidPref { key, value } => {
            let (bool_val, int_val) = match value {
                AndroidPrefValue::Bool(b) => (Some(b), None),
                AndroidPrefValue::Int(i) => (None, Some(i)),
            };
            Some(HostAction::SetAndroidPref {
                key,
                bool_val,
                int_val,
            })
        }
        UiEvent::LoadWords(language) => Some(HostAction::LoadWords { language }),
        UiEvent::OpenKeyboardModes => Some(HostAction::OpenKeyboardModes),
        UiEvent::AddEnWord { word } => Some(HostAction::AddEnWord { word }),
        UiEvent::EditEnWord { index, word } => {
            let old_word = state.en_words.get(index)?.word.clone();
            Some(HostAction::EditEnWord { old_word, word })
        }
        UiEvent::RemoveEnWord(index) => {
            let old_word = state.en_words.get(index)?.word.clone();
            Some(HostAction::RemoveEnWord { old_word })
        }
        UiEvent::AddZhWord { word, code } => {
            let pinyin = sebtype_client::rime::normalize_pinyin(&code);
            if !sebtype_client::rime::valid_word(&word, &pinyin) {
                state.toast = Msg::PinyinLettersOnly;
                state.toast_arg.clear();
                return None;
            }
            state.edit_zh_add_word = sebtype_ui::rune::TextEdit::new("");
            state.edit_zh_add_code = sebtype_ui::rune::TextEdit::new("");
            Some(HostAction::AddZhWord {
                word: word.trim().to_owned(),
                code: pinyin,
            })
        }
        UiEvent::EditZhWord { index, word, code } => {
            let pinyin = sebtype_client::rime::normalize_pinyin(&code);
            if !sebtype_client::rime::valid_word(&word, &pinyin) {
                state.toast = Msg::PinyinLettersOnly;
                state.toast_arg.clear();
                return None;
            }
            let old = state.zh_words.get(index)?.clone();
            state.zh_editing = None;
            Some(HostAction::EditZhWord {
                old_word: old.word,
                old_code: old.code,
                word: word.trim().to_owned(),
                code: pinyin,
            })
        }
        UiEvent::RemoveZhWord(index) => {
            let old = state.zh_words.get(index)?.clone();
            Some(HostAction::RemoveZhWord {
                old_word: old.word,
                old_code: old.code,
            })
        }
        UiEvent::AddJaWord { reading, word, pos } => {
            if !sebtype_client::mozc::valid_word(&reading, &word) {
                state.toast = Msg::ReadingHiraganaOnly;
                state.toast_arg.clear();
                return None;
            }
            state.edit_ja_add_reading = sebtype_ui::rune::TextEdit::new("");
            state.edit_ja_add_word = sebtype_ui::rune::TextEdit::new("");
            Some(HostAction::AddJaWord {
                reading: reading.trim().to_owned(),
                word: word.trim().to_owned(),
                pos,
            })
        }
        UiEvent::EditJaWord {
            index,
            reading,
            word,
            pos,
        } => {
            if !sebtype_client::mozc::valid_word(&reading, &word) {
                state.toast = Msg::ReadingHiraganaOnly;
                state.toast_arg.clear();
                return None;
            }
            let old = state.ja_words.get(index)?.clone();
            let pos_changed = pos != state.ja_edit_orig_pos;
            state.ja_editing = None;
            Some(HostAction::EditJaWord {
                old_reading: old.reading,
                old_word: old.word,
                old_raw_pos: old.raw_pos,
                reading: reading.trim().to_owned(),
                word: word.trim().to_owned(),
                pos,
                pos_changed,
            })
        }
        UiEvent::RemoveJaWord(index) => {
            let old = state.ja_words.get(index)?.clone();
            Some(HostAction::RemoveJaWord {
                old_reading: old.reading,
                old_word: old.word,
                old_raw_pos: old.raw_pos,
            })
        }
        UiEvent::ImportJaDictFile => Some(HostAction::ImportJaDictFile),
        UiEvent::Forget(language) => Some(HostAction::Forget { language }),
        UiEvent::SyncToggled(on) => Some(HostAction::SyncToggled { on }),
        UiEvent::SaveLogin {
            server,
            user,
            password,
        } => Some(HostAction::SaveLogin {
            server,
            user: user.trim().to_owned(),
            password,
        }),
        UiEvent::CheckLogin {
            server,
            user,
            password,
        } => {
            state.login_check_gen = state.login_check_gen.wrapping_add(1);
            let check_gen = state.login_check_gen;
            state.login_check = SyncCheck::Checking;
            Some(HostAction::CheckLogin {
                server,
                user: user.trim().to_owned(),
                password,
                target: SyncCheckTarget::Login,
                check_gen,
            })
        }
        UiEvent::CheckConnection => {
            state.sync_check = SyncCheck::Checking;
            Some(HostAction::CheckConnection)
        }
        UiEvent::DeleteOnServer => Some(HostAction::DeleteOnServer),
        UiEvent::ExportSettings => Some(HostAction::ExportSettings {
            include_clipboard: state.android.export_clipboard,
        }),
        UiEvent::ImportSettings => Some(HostAction::ImportSettings),
        UiEvent::OpenHelp => Some(HostAction::OpenHelp),
        UiEvent::OpenUrl(url) => Some(HostAction::OpenUrl { url }),
        UiEvent::LoadLicense(index) => {
            let files = state
                .credits
                .get(index)
                .map(|c| c.files.clone())
                .unwrap_or_default();
            Some(HostAction::LoadLicense { index, files })
        }
        UiEvent::UpdateAutoChanged => Some(HostAction::UpdateAutoChanged {
            auto: state.update_auto,
        }),
        UiEvent::CheckUpdates => {
            state.update_status = UpdateStatus::Checking;
            Some(HostAction::CheckUpdates)
        }
        UiEvent::InstallUpdate => Some(HostAction::InstallUpdate),
        UiEvent::LoadMoreReleases => {
            let page = state.releases_page + 1;
            Some(HostAction::LoadMoreReleases { page })
        }
        UiEvent::SetupEnableKeyboard => Some(HostAction::SetupEnableKeyboard),
        UiEvent::SetupChooseKeyboard => Some(HostAction::SetupChooseKeyboard),
        UiEvent::SetupSaveSync {
            server,
            user,
            password,
        } => {
            if state.setup.sync_check.failed() {
                state.setup.sync_check = SyncCheck::None;
                state.setup.sync_busy = false;
                state.setup.android_sync_passed = true;
                Some(HostAction::SaveLogin {
                    server,
                    user: user.trim().to_owned(),
                    password,
                })
            } else {
                state.setup.sync_check_gen = state.setup.sync_check_gen.wrapping_add(1);
                let check_gen = state.setup.sync_check_gen;
                state.setup.sync_busy = true;
                state.setup.sync_check = SyncCheck::Checking;
                Some(HostAction::CheckLogin {
                    server,
                    user: user.trim().to_owned(),
                    password,
                    target: SyncCheckTarget::Setup,
                    check_gen,
                })
            }
        }
        UiEvent::SetupFinish => {
            state.mode = AppMode::Configurator;
            state.narrow_page_open = false;
            state.sub = SubPage::None;
            Some(HostAction::SetupFinish)
        }
        UiEvent::ImportConfirm => Some(HostAction::ImportConfirm),
        UiEvent::ImportCancel => Some(HostAction::ImportCancel),
        UiEvent::CloseWindow
        | UiEvent::CandidatesChanged
        | UiEvent::ThemeChanged
        | UiEvent::SetupStartInstall
        | UiEvent::SetupSaveCommon
        | UiEvent::SetupSkipSync
        | UiEvent::SetupRecheck
        | UiEvent::SetupFix(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sebtype_ui::model::FormFactor;

    #[test]
    fn parses_credits_tsv_and_maps_android_events() {
        let tsv = "# comment\nSebType\tApache-2.0\thttps://github.com/S-Sebb/SebType\tlicenses/A.txt,licenses/B.txt\nRune\tApache-2.0\thttps://github.com/anomalyco/rune\tlicenses/Apache-2.0.txt\n";
        let items = parse_credits_tsv(tsv);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "SebType");
        assert_eq!(items[0].files, vec!["licenses/A.txt", "licenses/B.txt"]);
        assert_eq!(items[1].name, "Rune");

        let mut st = UiState::new(FormFactor::Mobile, Locale::En);
        let act = map_ui_event(
            &mut st,
            UiEvent::SetAndroidPref {
                key: AndroidPrefKey::NumberRow,
                value: AndroidPrefValue::Bool(true),
            },
        )
        .unwrap();
        assert_eq!(
            act,
            HostAction::SetAndroidPref {
                key: AndroidPrefKey::NumberRow,
                bool_val: Some(true),
                int_val: None,
            }
        );
        assert_eq!(
            serde_json::to_string(&act).unwrap(),
            r#"{"type":"set_android_pref","key":"number_row","bool_val":true}"#
        );
        let ninekey_json = serde_json::to_string(&HostAction::SetAndroidPref {
            key: AndroidPrefKey::EnLayout9key,
            bool_val: Some(true),
            int_val: None,
        })
        .unwrap();
        assert_eq!(
            ninekey_json,
            r#"{"type":"set_android_pref","key":"en_layout_9key","bool_val":true}"#
        );
        assert_eq!(
            serde_json::to_string(&HostAction::LoadWords {
                language: LangId::Zh,
            })
            .unwrap(),
            r#"{"type":"load_words","language":"zh"}"#
        );
        assert_eq!(
            serde_json::to_string(&HostAction::Forget {
                language: LangId::Wb,
            })
            .unwrap(),
            r#"{"type":"forget","language":"wb"}"#
        );

        // Word edit sends original identity and preserves Japanese POS when unchanged.
        st.ja_words.push(JaWordItem {
            reading: "せぶ".into(),
            word: "SebType".into(),
            pos: 0,
            raw_pos: Some(42),
        });
        st.ja_edit_orig_pos = 0;
        let ja_edit = map_ui_event(
            &mut st,
            UiEvent::EditJaWord {
                index: 0,
                reading: "せぶたいぷ".into(),
                word: "SebType".into(),
                pos: 0,
            },
        )
        .unwrap();
        assert_eq!(
            ja_edit,
            HostAction::EditJaWord {
                old_reading: "せぶ".into(),
                old_word: "SebType".into(),
                old_raw_pos: Some(42),
                reading: "せぶたいぷ".into(),
                word: "SebType".into(),
                pos: 0,
                pos_changed: false,
            }
        );

        // Offline-first privacy: OpenedAboutPage does not auto-fetch when update_auto is off.
        st.update_auto = false;
        let about = map_ui_event(&mut st, UiEvent::OpenedAboutPage).unwrap();
        assert_eq!(
            about,
            HostAction::OpenedAboutPage {
                auto_fetch_releases: false,
            }
        );
        assert!(!st.releases_loading);

        // Invalid pinyin triggers toast locally without emitting AddZhWord
        let bad = map_ui_event(
            &mut st,
            UiEvent::AddZhWord {
                word: "测试".into(),
                code: "123".into(),
            },
        );
        assert!(bad.is_none());
        assert_eq!(st.toast, Msg::PinyinLettersOnly);

        // Snapshot without Wubi fields preserves defaults; explicit Wubi fields apply & emit.
        let legacy_snap: SettingsSnapshotDto =
            serde_json::from_str(r#"{"zh_traditional":true,"zh_emoji":false}"#).unwrap();
        apply_snapshot(&mut st, legacy_snap);
        assert!(st.zh_traditional);
        assert!(!st.zh_emoji);
        assert!(st.wubi_pinyin_fallback);
        assert!(!st.wubi_dynamic_freq);

        let wubi_snap: SettingsSnapshotDto =
            serde_json::from_str(r#"{"wubi_pinyin_fallback":false,"wubi_dynamic_freq":true}"#)
                .unwrap();
        apply_snapshot(&mut st, wubi_snap);
        assert!(!st.wubi_pinyin_fallback);
        assert!(st.wubi_dynamic_freq);

        let zh_act = map_ui_event(&mut st, UiEvent::ZhChanged).unwrap();
        assert_eq!(
            zh_act,
            HostAction::SetZhSettings {
                traditional: true,
                full_punct: true,
                emoji: false,
                wubi_pinyin_fallback: false,
                wubi_dynamic_freq: true,
            }
        );
        assert_eq!(
            serde_json::to_string(&zh_act).unwrap(),
            r#"{"type":"set_zh_settings","traditional":true,"full_punct":true,"emoji":false,"wubi_pinyin_fallback":false,"wubi_dynamic_freq":true}"#
        );
    }

    #[test]
    fn applies_paginated_github_releases() {
        let mut st = UiState::new(FormFactor::Mobile, Locale::En);
        let raw = r###"[
            {"tag_name":"v0.8.0","draft":false,"prerelease":false,"body":"## New\n- Unified Rune UI"},
            {"tag_name":"v0.7.0","draft":false,"prerelease":false,"body":"## Fixed\n- Faster typing"}
        ]"###;
        apply_releases_page(&mut st, 1, raw).unwrap();
        assert_eq!(st.releases_page, 1);
        assert!(!st.releases_has_more);
        assert_eq!(st.release_history.len(), 2);
        assert_eq!(st.release_history[0].version, "0.8.0");
        assert_eq!(st.release_history[1].version, "0.7.0");
    }
}
