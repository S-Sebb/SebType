//! Typed JSON protocol between Kotlin `SettingsBridge` (`:settings` process) and Rust `UiState`.

use sebtype_client::update as client_update;
use sebtype_ui::i18n::Locale;
use sebtype_ui::model::{
    AndroidPrefs, AppMode, CreditItem, EnWordItem, FuzzyItem, ImportKind, JaWordItem, LangItem,
    Msg, NoteLine, NoteSpan, Page, ReleaseNoteEntry, SubPage, SyncCheck, SyncStatus, UiEvent,
    UiState, UpdateStatus, ZhWordItem,
};
use serde::{Deserialize, Serialize};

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
    OpenedAboutPage,
    SetLanguages {
        order: Vec<String>,
    },
    SetConf {
        section: String,
        key: String,
        value: String,
    },
    SetZhSettings {
        traditional: bool,
        full_punct: bool,
        emoji: bool,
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
    SetAndroidPrefs {
        prefs: AndroidPrefsDto,
    },
    OpenKeyboardModes,
    AddEnWord {
        word: String,
    },
    EditEnWord {
        index: usize,
        word: String,
    },
    RemoveEnWord {
        index: usize,
    },
    AddZhWord {
        word: String,
        code: String,
    },
    EditZhWord {
        index: usize,
        word: String,
        code: String,
    },
    RemoveZhWord {
        index: usize,
    },
    AddJaWord {
        reading: String,
        word: String,
        pos: usize,
    },
    EditJaWord {
        index: usize,
        reading: String,
        word: String,
        pos: usize,
    },
    RemoveJaWord {
        index: usize,
    },
    ImportJaDictFile,
    Forget {
        language: String,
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
        target: String,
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
    match target {
        "setup" => {
            state.mode = AppMode::Setup;
            state.sub = SubPage::None;
        }
        "home" => {
            state.mode = AppMode::Configurator;
            state.narrow_page_open = false;
            state.sub = SubPage::None;
        }
        "languages" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Languages);
        }
        "fuzzy" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Languages);
            state.open_sub(SubPage::FuzzyPinyin);
        }
        "words/en" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Languages);
            state.open_sub(SubPage::EnWords);
        }
        "words/zh" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Languages);
            state.open_sub(SubPage::ZhWords);
        }
        "words/ja" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Languages);
            state.open_sub(SubPage::JaWords);
        }
        "keyboard" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Keyboard);
        }
        "privacy" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Privacy);
        }
        "sync" | "backup" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::Sync);
        }
        "about" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::About);
        }
        "tips" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::About);
            state.open_sub(SubPage::Tips);
        }
        "credits" => {
            state.mode = AppMode::Configurator;
            state.navigate(Page::About);
            state.open_sub(SubPage::Credits);
        }
        _ => {}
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
            if state.updates_enabled && state.releases_page == 0 && !state.releases_loading {
                state.releases_loading = true;
            }
            Some(HostAction::OpenedAboutPage)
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
        UiEvent::AndroidPrefChanged => Some(HostAction::SetAndroidPrefs {
            prefs: AndroidPrefsDto::from(&state.android),
        }),
        UiEvent::OpenKeyboardModes => Some(HostAction::OpenKeyboardModes),
        UiEvent::AddEnWord { word } => Some(HostAction::AddEnWord { word }),
        UiEvent::EditEnWord { index, word } => Some(HostAction::EditEnWord { index, word }),
        UiEvent::RemoveEnWord(index) => Some(HostAction::RemoveEnWord { index }),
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
            state.zh_editing = None;
            Some(HostAction::EditZhWord {
                index,
                word: word.trim().to_owned(),
                code: pinyin,
            })
        }
        UiEvent::RemoveZhWord(index) => Some(HostAction::RemoveZhWord { index }),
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
            state.ja_editing = None;
            Some(HostAction::EditJaWord {
                index,
                reading: reading.trim().to_owned(),
                word: word.trim().to_owned(),
                pos,
            })
        }
        UiEvent::RemoveJaWord(index) => Some(HostAction::RemoveJaWord { index }),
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
            state.login_check = SyncCheck::Checking;
            Some(HostAction::CheckLogin {
                server,
                user: user.trim().to_owned(),
                password,
                target: "login".into(),
            })
        }
        UiEvent::CheckConnection => Some(HostAction::CheckConnection),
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
        UiEvent::CheckUpdates => Some(HostAction::CheckUpdates),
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
                state.setup.sync_busy = true;
                state.setup.sync_check = SyncCheck::Checking;
                Some(HostAction::CheckLogin {
                    server,
                    user: user.trim().to_owned(),
                    password,
                    target: "setup".into(),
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
        st.android.number_row = true;
        st.android.long_press_ms = 350;
        let act = map_ui_event(&mut st, UiEvent::AndroidPrefChanged).unwrap();
        match act {
            HostAction::SetAndroidPrefs { prefs } => {
                assert!(prefs.number_row);
                assert_eq!(prefs.long_press_ms, 350);
            }
            other => panic!("unexpected action: {other:?}"),
        }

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
