//! Platform-agnostic view state and typed events shared by PC (Linux/Windows) and Mobile (Android).

use rune::{SecretInput, TextEdit};

use crate::i18n::Locale;
use crate::theme::metrics;

/// Target device form factor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FormFactor {
    #[default]
    Desktop,
    Mobile,
}

/// Effective responsive layout mode computed from `(FormFactor, viewport_width)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutMode {
    DesktopWide,
    Narrow,
    Mobile,
}

impl LayoutMode {
    pub fn from_viewport(form_factor: FormFactor, width: f32) -> Self {
        if form_factor == FormFactor::Mobile {
            Self::Mobile
        } else if width < metrics::NARROW_BREAKPOINT {
            Self::Narrow
        } else {
            Self::DesktopWide
        }
    }

    #[inline]
    pub fn is_narrow(self) -> bool {
        !matches!(self, Self::DesktopWide)
    }

    #[inline]
    pub fn is_mobile(self) -> bool {
        matches!(self, Self::Mobile)
    }
}

/// Whether the window renders the Configurator, the Setup Wizard, or Android's Import sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppMode {
    #[default]
    Configurator,
    Setup,
    Import,
}

/// Top-level Configurator sidebar sections (matching the original 0..=5 page indices).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Languages = 0,
    Keyboard = 1,
    Theme = 2,
    Privacy = 3,
    Sync = 4,
    About = 5,
}

impl Page {
    pub const ALL: &'static [Page] = &[
        Page::Languages,
        Page::Keyboard,
        Page::Theme,
        Page::Privacy,
        Page::Sync,
        Page::About,
    ];

    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Self::Keyboard,
            2 => Self::Theme,
            3 => Self::Privacy,
            4 => Self::Sync,
            5 => Self::About,
            _ => Self::Languages,
        }
    }
}

/// Sub-screens pushed inside a Configurator page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SubPage {
    #[default]
    None,
    FuzzyPinyin,
    EnWords,
    ZhWords,
    JaWords,
    SyncLogin,
    Tips,
    Credits,
    License(usize),
}

impl SubPage {
    pub fn from_page_and_sub(page: Page, sub: i32) -> Self {
        match (page, sub) {
            (Page::Languages, 1) => Self::FuzzyPinyin,
            (Page::Languages, 2) => Self::ZhWords,
            (Page::Languages, 3) => Self::JaWords,
            (Page::Sync, 1) => Self::SyncLogin,
            _ => Self::None,
        }
    }
}

/// One language row (`id`: `"en"`, `"zh"`, `"wb"`, `"ja"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LangItem {
    pub id: String,
    pub on: bool,
}

/// One fuzzy pinyin toggle row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyItem {
    pub label: String,
    pub on: bool,
}

/// One personal English word entry (Android user dictionary).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnWordItem {
    pub word: String,
}

/// One personal Chinese word entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZhWordItem {
    pub word: String,
    pub code: String,
}

/// One personal Japanese word entry (`pos` indexes `Strs::ja_pos_labels()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JaWordItem {
    pub reading: String,
    pub word: String,
    pub pos: usize,
    /// Optional platform-native POS code (e.g. Android `MozcPos`) preserved verbatim when editing
    /// a word without changing its part of speech.
    pub raw_pos: Option<i32>,
}

/// One component entry from `assets/credits.tsv` (Android About › Licence and credits).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreditItem {
    pub name: String,
    pub license: String,
    pub url: String,
    pub files: Vec<String>,
}

/// Detected kind of file opened in Android's `ImportActivity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportKind {
    Backup,
    RimeWordList,
    RimeLearnedWords,
    MozcDictionary,
    EnglishWords,
}

/// State for Android's `ImportActivity` file-import flow rendered in Rune.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportState {
    pub file_name: String,
    pub loading: bool,
    pub importing: bool,
    pub kind: Option<ImportKind>,
    pub language: String,
}

/// Android phone-only keyboard & privacy options (persisted via multi-process DataStore).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AndroidPrefs {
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

impl Default for AndroidPrefs {
    fn default() -> Self {
        Self {
            quick_switch: true,
            en_layout_9key: false,
            zh_layout_9key: false,
            autocorrect: true,
            capitalise: true,
            double_space_period: true,
            emoji_suggestions: true,
            number_row: false,
            show_hints: true,
            long_press_ms: 300,
            key_popup: true,
            vibrate: true,
            vibrate_strength: 50,
            sound: false,
            incognito: false,
            clipboard_history: false,
            export_clipboard: false,
        }
    }
}

/// Toast message identifier emitted by background jobs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Msg {
    #[default]
    None,
    Applied,
    ZhRedeployed,
    JaNextTime,
    ThemeNextTime,
    SavedZh,
    SavedJa,
    DeletedZh,
    Deleted,
    NothingLearned,
    Forgotten,
    Exported,
    Imported,
    NotABackup,
    PinyinLettersOnly,
    ReadingHiraganaOnly,
    WordsChanged,
    WordGone,
    Failed,
    SyncDeleted,
    SyncDeleteFailed,
}

/// What Sync's status line shows under the toggle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SyncStatus {
    #[default]
    Off,
    NotYet,
    Syncing,
    Synced,
    Offline,
    LoginFailed,
}

/// Result of a live server + login check (#452).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SyncCheck {
    #[default]
    None,
    Checking,
    Connected,
    LoginFailed,
    Unreachable,
    NotSebType,
    Tls,
}

impl SyncCheck {
    pub fn failed(self) -> bool {
        !matches!(self, Self::None | Self::Checking | Self::Connected)
    }
}

/// About page's update status (#422).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    None,
    Checking,
    UpToDate,
    Available,
    Offline,
    Downloading,
    Installing,
    Installed,
    Failed,
}

impl UpdateStatus {
    pub fn is_busy(self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading | Self::Installing | Self::Installed
        )
    }
}

/// Inline styled span for parsed release notes (#428, #764).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteSpan {
    pub text: String,
    pub bold: bool,
}

/// Parsed release note block for About page (#428).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteLine {
    Heading(String),
    Bullet(Vec<NoteSpan>),
    Text(Vec<NoteSpan>),
}

/// One version block in the SebChat-style infinite-scroll release changelog ("What's new").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseNoteEntry {
    /// Version string without leading `v` (e.g. `"0.8.0"`).
    pub version: String,
    pub lines: Vec<NoteLine>,
}

/// Canonical SebType language / engine identifier (`"en"`, `"zh"`, `"wb"`, `"ja"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LangId {
    En,
    Zh,
    Wb,
    Ja,
}

impl LangId {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Zh => "zh",
            Self::Wb => "wb",
            Self::Ja => "ja",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s {
            "en" => Some(Self::En),
            "zh" => Some(Self::Zh),
            "wb" => Some(Self::Wb),
            "ja" => Some(Self::Ja),
            _ => None,
        }
    }
}

/// Exhaustive key enum for single-key Android preference writes (preserves exact Kotlin wire names).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AndroidPrefKey {
    QuickSwitch,
    EnLayout9key,
    ZhLayout9key,
    Autocorrect,
    Capitalise,
    DoubleSpacePeriod,
    EmojiSuggestions,
    NumberRow,
    ShowHints,
    LongPressMs,
    KeyPopup,
    Vibrate,
    VibrateStrength,
    Sound,
    Incognito,
    ClipboardHistory,
    ExportClipboard,
}

impl AndroidPrefKey {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::QuickSwitch => "quick_switch",
            Self::EnLayout9key => "en_layout_9key",
            Self::ZhLayout9key => "zh_layout_9key",
            Self::Autocorrect => "autocorrect",
            Self::Capitalise => "capitalise",
            Self::DoubleSpacePeriod => "double_space_period",
            Self::EmojiSuggestions => "emoji_suggestions",
            Self::NumberRow => "number_row",
            Self::ShowHints => "show_hints",
            Self::LongPressMs => "long_press_ms",
            Self::KeyPopup => "key_popup",
            Self::Vibrate => "vibrate",
            Self::VibrateStrength => "vibrate_strength",
            Self::Sound => "sound",
            Self::Incognito => "incognito",
            Self::ClipboardHistory => "clipboard_history",
            Self::ExportClipboard => "export_clipboard",
        }
    }
}

/// Active modal confirmation overlay in Configurator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmDialog {
    Forget(LangId),
    DeleteOnServer,
}

/// Setup Wizard step (#435, #444, #471).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SetupStep {
    #[default]
    Welcome = 0,
    Installing = 1,
    Common = 2,
    Sync = 3,
    Ready = 4,
}

impl SetupStep {
    pub fn from_index(i: i32) -> Self {
        match i {
            1 => Self::Installing,
            2 => Self::Common,
            3 => Self::Sync,
            4 => Self::Ready,
            _ => Self::Welcome,
        }
    }
}

/// Setup Wizard installation sub-phase (Linux).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InstallPhase {
    #[default]
    Packages = 0,
    UserSetup = 1,
    Failed = 2,
}

/// Kind of post-install readiness check row (#445).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyCheckKind {
    LinuxImRunning,
    SessionEnvLogin,
    ConflictingImModule,
    WindowsTipMissing,
    LeftoverFcitx5Autostart,
}

/// One post-install readiness check row (#445).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyCheck {
    pub kind: ReadyCheckKind,
    pub ok: bool,
    pub own: bool,
    pub file: String,
    pub line: i32,
    pub text: String,
}

/// Setup Wizard state block.
#[derive(Debug)]
pub struct SetupState {
    pub first_step: SetupStep,
    pub show_langs: bool,
    pub installed: bool,
    pub upgrade: bool,
    pub step: SetupStep,
    pub install_phase: InstallPhase,
    pub install_error: String,
    pub ready_checks: Vec<ReadyCheck>,
    pub ready: bool,
    pub fixing: Option<usize>,
    pub ready_error: String,
    pub sync_busy: bool,
    pub sync_error: String,
    pub sync_check: SyncCheck,
    pub open_configurator: bool,
    pub lang_en: bool,
    pub lang_zh: bool,
    pub lang_wb: bool,
    pub lang_ja: bool,
    pub traditional: bool,
    pub page_size: i32,
    pub picnic: bool,
    pub vertical: bool,
    pub common_busy: bool,
    pub common_error: String,
    pub edit_sync_server: TextEdit,
    pub edit_sync_user: TextEdit,
    pub edit_sync_password: SecretInput,
    /// Snapshot of credentials at last edit (`password` tracked via `SecretInput::revision()`)
    /// so typing resets `sync_check` cleanly even when password length is unchanged.
    pub last_sync_inputs: (String, String, u64),
    /// Monotonic generation bumped on credential edits / submissions to drop stale check replies.
    pub sync_check_gen: u64,
    // Android 5-step setup progression (`Setup.kt` parity: enable -> choose -> common -> sync -> tips)
    pub android_enabled: bool,
    pub android_chosen: bool,
    pub android_common_passed: bool,
    pub android_sync_passed: bool,
}

impl Default for SetupState {
    fn default() -> Self {
        Self {
            first_step: SetupStep::Welcome,
            show_langs: true,
            installed: false,
            upgrade: false,
            step: SetupStep::Welcome,
            install_phase: InstallPhase::Packages,
            install_error: String::new(),
            ready_checks: Vec::new(),
            ready: false,
            fixing: None,
            ready_error: String::new(),
            sync_busy: false,
            sync_error: String::new(),
            sync_check: SyncCheck::None,
            open_configurator: true,
            lang_en: true,
            lang_zh: true,
            lang_wb: false,
            lang_ja: true,
            traditional: false,
            page_size: 6,
            picnic: true,
            vertical: false,
            common_busy: false,
            common_error: String::new(),
            edit_sync_server: TextEdit::new(""),
            edit_sync_user: TextEdit::new(""),
            edit_sync_password: SecretInput::new(""),
            last_sync_inputs: (String::new(), String::new(), 0),
            sync_check_gen: 0,
            android_enabled: false,
            android_chosen: false,
            android_common_passed: false,
            android_sync_passed: false,
        }
    }
}

impl SetupState {
    pub fn langs_on_count(&self) -> usize {
        usize::from(self.lang_en)
            + usize::from(self.lang_zh)
            + usize::from(self.lang_wb)
            + usize::from(self.lang_ja)
    }

    pub fn sync_password_string(&self) -> String {
        self.edit_sync_password.expose_secret(|s| s.to_string())
    }
}

/// Validates and normalizes a sync server input using the shared `sebtype-client` parser
/// (preserving IPv6 literal, port, and loopback rules).
pub fn normalize_sync_server(raw: &str) -> Option<String> {
    sebtype_client::sync::normalize_server(raw)
}

pub fn server_input_valid(server: &str) -> bool {
    let trimmed = server.trim();
    trimmed.is_empty() || normalize_sync_server(trimmed).is_some()
}

pub fn can_submit_sync(server: &str, user: &str, password: &str) -> bool {
    !server.trim().is_empty()
        && !user.trim().is_empty()
        && !password.is_empty()
        && normalize_sync_server(server).is_some()
}

/// Precomputed word-list search filter (allocates at most once per frame instead of per word).
#[derive(Clone, Debug)]
pub struct WordFilter {
    query_lower: String,
    pinyin_only: String,
}

impl WordFilter {
    pub fn new(query: &str) -> Self {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Self {
                query_lower: String::new(),
                pinyin_only: String::new(),
            };
        }
        let query_lower = trimmed.to_lowercase();
        let pinyin_only: String = query_lower
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect();
        Self {
            query_lower,
            pinyin_only,
        }
    }

    #[inline]
    pub fn matches(&self, word: &str, code: &str) -> bool {
        if self.query_lower.is_empty() {
            return true;
        }
        if contains_lowercase(word, &self.query_lower) {
            return true;
        }
        if code.is_empty() {
            return false;
        }
        if code.bytes().all(|b| !b.is_ascii_uppercase()) && code.is_ascii() {
            code.contains(&self.query_lower)
                || (!self.pinyin_only.is_empty() && code.contains(&self.pinyin_only))
        } else {
            let code_lower = code.to_lowercase();
            code_lower.contains(&self.query_lower)
                || (!self.pinyin_only.is_empty() && code_lower.contains(&self.pinyin_only))
        }
    }
}

#[inline]
fn contains_lowercase(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && haystack.bytes().all(|b| !b.is_ascii_uppercase()) {
        haystack.contains(needle_lower)
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

/// Word filter matching word, code/reading, or stripped ASCII pinyin.
pub fn word_matches(query: &str, word: &str, code: &str) -> bool {
    WordFilter::new(query).matches(word, code)
}

/// Typed single-preference value emitted on Android so toggling one setting never overwrites
/// unrelated preferences or incognito state (#923).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AndroidPrefValue {
    Bool(bool),
    Int(i32),
}

/// Events emitted by `sebtype-ui` for the platform host (`pc/configurator` or Android) to handle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiEvent {
    // Window chrome
    CloseWindow,
    // Configurator navigation side-effects
    OpenedSyncPage,
    OpenedAboutPage,
    // Languages & input methods
    SetLang {
        index: usize,
        on: bool,
    },
    MoveLang {
        from: usize,
        to: usize,
    },
    ZhChanged,
    FuzzyChanged {
        index: usize,
        on: bool,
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
    RemoveZhWord(usize),
    JaChanged,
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
    RemoveJaWord(usize),
    // Keyboard & Theme
    CandidatesChanged,
    ThemeChanged,
    // Privacy
    LearnChanged,
    Forget(LangId),
    // Sync & Backup
    SyncToggled(bool),
    SaveLogin {
        server: String,
        user: String,
        password: String,
    },
    CheckLogin {
        server: String,
        user: String,
        password: String,
    },
    CheckConnection,
    DeleteOnServer,
    ExportSettings,
    ImportSettings,
    // About & Updates
    OpenHelp,
    UpdateAutoChanged,
    CheckUpdates,
    InstallUpdate,
    LoadMoreReleases,
    // Setup Wizard
    SetupStartInstall,
    SetupSaveCommon,
    SetupSaveSync {
        server: String,
        user: String,
        password: String,
    },
    SetupSkipSync,
    SetupFinish,
    SetupRecheck,
    SetupFix(usize),
    // Android-specific settings, setup, words, credits, and import events
    SetAndroidPref {
        key: AndroidPrefKey,
        value: AndroidPrefValue,
    },
    LoadWords(LangId),
    OpenKeyboardModes,
    AddEnWord {
        word: String,
    },
    EditEnWord {
        index: usize,
        word: String,
    },
    RemoveEnWord(usize),
    ImportJaDictFile,
    OpenUrl(String),
    LoadLicense(usize),
    SetupEnableKeyboard,
    SetupChooseKeyboard,
    ImportConfirm,
    ImportCancel,
}

/// Complete UI state for `sebtype-ui` (supports both Configurator and Setup Wizard on Desktop & Mobile).
#[derive(Debug)]
pub struct UiState {
    pub form_factor: FormFactor,
    pub mode: AppMode,
    pub locale: Locale,
    /// When true (Windows RDP / software fallback), renders an opaque square Picnic outer frame.
    pub opaque_chrome: bool,
    pub version: String,
    pub system: String, // "Linux", "Windows", or "Android"

    // Configurator navigation & dialogs
    pub page: Page,
    pub sub: SubPage,
    /// On narrow/mobile viewports, whether the detail page is open (vs the top-level section list).
    pub narrow_page_open: bool,
    pub confirm: Option<ConfirmDialog>,
    pub hovered_window_btn: Option<u8>,

    // Languages & Chinese / Japanese settings
    pub zh_available: bool,
    pub ja_available: bool,
    pub langs_ready: bool,
    pub langs: Vec<LangItem>,
    pub zh_traditional: bool,
    pub zh_full_punct: bool,
    pub zh_emoji: bool,
    pub wubi_pinyin_fallback: bool,
    pub wubi_dynamic_freq: bool,
    pub fuzzy: Vec<FuzzyItem>,
    pub zh_words: Vec<ZhWordItem>,
    pub zh_editing: Option<usize>,
    pub edit_zh_add_word: TextEdit,
    pub edit_zh_add_code: TextEdit,
    pub edit_zh_query: TextEdit,
    pub edit_zh_edit_word: TextEdit,
    pub edit_zh_edit_code: TextEdit,

    pub ja_half_space: bool,
    pub ja_words: Vec<JaWordItem>,
    pub ja_add_pos: usize,
    pub ja_editing: Option<usize>,
    pub edit_ja_add_reading: TextEdit,
    pub edit_ja_add_word: TextEdit,
    pub edit_ja_query: TextEdit,
    pub edit_ja_edit_reading: TextEdit,
    pub edit_ja_edit_word: TextEdit,
    pub ja_edit_pos: usize,
    pub ja_edit_orig_pos: usize,

    // Android English personal words, Try Typing field, and phone-only preferences
    pub settings_ready: bool,
    pub en_words: Vec<EnWordItem>,
    pub en_editing: Option<usize>,
    pub edit_en_add_word: TextEdit,
    pub edit_en_query: TextEdit,
    pub edit_en_edit_word: TextEdit,
    pub edit_try_typing: TextEdit,
    pub android_size_try_open: bool,
    pub android: AndroidPrefs,
    pub credits: Vec<CreditItem>,
    pub license_texts: Vec<(String, String)>,
    pub import: ImportState,

    // Candidate window & Theme & Privacy
    pub page_size: i32,
    pub vertical: bool,
    pub font_size: i32,
    pub picnic: bool,
    pub pinyin_row: bool,
    pub learn: bool,

    // Sync
    pub sync_on: bool,
    pub sync_status: SyncStatus,
    pub sync_at: String,
    pub sync_server: String,
    pub sync_user: String,
    pub sync_check: SyncCheck,
    pub login_check: SyncCheck,
    pub login_invalid: bool,
    pub edit_login_server: TextEdit,
    pub edit_login_user: TextEdit,
    pub edit_login_password: SecretInput,
    pub last_login_inputs: (String, String, u64),
    pub login_check_gen: u64,

    // Updates & infinite-scroll release changelog
    pub updates_enabled: bool,
    pub update_needs_permission: bool,
    pub update_auto: bool,
    pub update_status: UpdateStatus,
    pub update_version: String,
    pub update_installed: String,
    pub update_checked: String,
    pub update_error: String,
    pub update_notes: Vec<NoteLine>,
    pub update_progress: f32,
    pub update_progress_text: String,
    pub update_awaiting_uac: bool,
    pub release_history: Vec<ReleaseNoteEntry>,
    pub releases_page: u32,
    pub releases_loading: bool,
    pub releases_has_more: bool,
    pub releases_error: String,

    // Toast
    pub toast: Msg,
    pub toast_arg: String,

    // Setup Wizard
    pub setup: SetupState,

    // Outbound host event queue drained after each Rune turn
    pub events: Vec<UiEvent>,
}

impl Default for UiState {
    fn default() -> Self {
        Self::new(FormFactor::Desktop, Locale::En)
    }
}

impl UiState {
    pub fn new(form_factor: FormFactor, locale: Locale) -> Self {
        Self {
            form_factor,
            mode: AppMode::Configurator,
            locale,
            opaque_chrome: false,
            version: "0.7.0".into(),
            system: if form_factor == FormFactor::Mobile {
                "Android".into()
            } else if cfg!(windows) {
                "Windows".into()
            } else {
                "Linux".into()
            },
            page: Page::Languages,
            sub: SubPage::None,
            narrow_page_open: false,
            confirm: None,
            hovered_window_btn: None,
            zh_available: true,
            ja_available: true,
            langs_ready: false,
            langs: vec![
                LangItem {
                    id: "en".into(),
                    on: true,
                },
                LangItem {
                    id: "zh".into(),
                    on: true,
                },
                LangItem {
                    id: "ja".into(),
                    on: true,
                },
                LangItem {
                    id: "wb".into(),
                    on: false,
                },
            ],
            zh_traditional: false,
            zh_full_punct: true,
            zh_emoji: true,
            wubi_pinyin_fallback: true,
            wubi_dynamic_freq: false,
            fuzzy: Vec::new(),
            zh_words: Vec::new(),
            zh_editing: None,
            edit_zh_add_word: TextEdit::new(""),
            edit_zh_add_code: TextEdit::new(""),
            edit_zh_query: TextEdit::new(""),
            edit_zh_edit_word: TextEdit::new(""),
            edit_zh_edit_code: TextEdit::new(""),
            ja_half_space: false,
            ja_words: Vec::new(),
            ja_add_pos: 0,
            ja_editing: None,
            edit_ja_add_reading: TextEdit::new(""),
            edit_ja_add_word: TextEdit::new(""),
            edit_ja_query: TextEdit::new(""),
            edit_ja_edit_reading: TextEdit::new(""),
            edit_ja_edit_word: TextEdit::new(""),
            ja_edit_pos: 0,
            ja_edit_orig_pos: 0,
            settings_ready: true,
            en_words: Vec::new(),
            en_editing: None,
            edit_en_add_word: TextEdit::new(""),
            edit_en_query: TextEdit::new(""),
            edit_en_edit_word: TextEdit::new(""),
            edit_try_typing: TextEdit::new(""),
            android_size_try_open: false,
            android: AndroidPrefs::default(),
            credits: Vec::new(),
            license_texts: Vec::new(),
            import: ImportState::default(),
            page_size: 5,
            vertical: false,
            font_size: 14,
            picnic: true,
            pinyin_row: true,
            learn: true,
            sync_on: false,
            sync_status: SyncStatus::Off,
            sync_at: String::new(),
            sync_server: String::new(),
            sync_user: String::new(),
            sync_check: SyncCheck::None,
            login_check: SyncCheck::None,
            login_invalid: false,
            edit_login_server: TextEdit::new(""),
            edit_login_user: TextEdit::new(""),
            edit_login_password: SecretInput::new(""),
            last_login_inputs: (String::new(), String::new(), 0),
            login_check_gen: 0,
            updates_enabled: true,
            update_needs_permission: false,
            update_auto: true,
            update_status: UpdateStatus::None,
            update_version: String::new(),
            update_installed: "0.7.0".into(),
            update_checked: String::new(),
            update_error: String::new(),
            update_notes: Vec::new(),
            update_progress: 0.0,
            update_progress_text: String::new(),
            update_awaiting_uac: false,
            release_history: Vec::new(),
            releases_page: 0,
            releases_loading: false,
            releases_has_more: true,
            releases_error: String::new(),
            toast: Msg::None,
            toast_arg: String::new(),
            setup: SetupState::default(),
            events: Vec::new(),
        }
    }

    pub fn new_setup(form_factor: FormFactor, locale: Locale) -> Self {
        let mut s = Self::new(form_factor, locale);
        s.mode = AppMode::Setup;
        s
    }

    #[inline]
    pub fn is_plain(&self) -> bool {
        self.mode == AppMode::Setup && !self.setup.picnic
    }

    #[inline]
    pub fn langs_on_count(&self) -> usize {
        self.langs.iter().filter(|l| l.on).count()
    }

    pub fn fuzzy_summary(&self) -> String {
        let on: Vec<&str> = self
            .fuzzy
            .iter()
            .filter(|f| f.on)
            .map(|f| f.label.as_str())
            .collect();
        on.join(" · ")
    }

    pub fn emit(&mut self, ev: UiEvent) {
        self.events.push(ev);
    }

    pub fn drain_events(&mut self) -> Vec<UiEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn navigate(&mut self, page: Page) {
        self.page = page;
        self.sub = SubPage::None;
        self.narrow_page_open = true;
        if page == Page::Sync && !self.sync_user.is_empty() {
            self.emit(UiEvent::OpenedSyncPage);
        } else if page == Page::About {
            self.emit(UiEvent::OpenedAboutPage);
        }
    }

    pub fn open_sub(&mut self, sub: SubPage) {
        self.sub = sub;
        match sub {
            SubPage::EnWords => {
                self.en_editing = None;
                self.edit_en_add_word = TextEdit::new("");
                self.edit_en_query = TextEdit::new("");
                if self.form_factor == FormFactor::Mobile {
                    self.emit(UiEvent::LoadWords(LangId::En));
                }
            }
            SubPage::ZhWords => {
                self.zh_editing = None;
                self.edit_zh_add_word = TextEdit::new("");
                self.edit_zh_add_code = TextEdit::new("");
                self.edit_zh_query = TextEdit::new("");
                if self.form_factor == FormFactor::Mobile {
                    self.emit(UiEvent::LoadWords(LangId::Zh));
                }
            }
            SubPage::JaWords => {
                self.ja_editing = None;
                self.edit_ja_add_reading = TextEdit::new("");
                self.edit_ja_add_word = TextEdit::new("");
                self.edit_ja_query = TextEdit::new("");
                self.ja_add_pos = 0;
                if self.form_factor == FormFactor::Mobile {
                    self.emit(UiEvent::LoadWords(LangId::Ja));
                }
            }
            SubPage::SyncLogin => {
                self.login_check_gen = self.login_check_gen.wrapping_add(1);
                self.login_check = SyncCheck::None;
                self.login_invalid = false;
                self.edit_login_server = TextEdit::new(self.sync_server.clone());
                self.edit_login_user = TextEdit::new(self.sync_user.clone());
                self.edit_login_password = SecretInput::new("");
                self.last_login_inputs = (
                    self.sync_server.clone(),
                    self.sync_user.clone(),
                    self.edit_login_password.revision(),
                );
            }
            SubPage::License(idx) => {
                self.license_texts.clear();
                self.emit(UiEvent::LoadLicense(idx));
            }
            SubPage::FuzzyPinyin | SubPage::Tips | SubPage::Credits | SubPage::None => {}
        }
    }

    /// Whether Back / Escape currently has an in-app navigation target to pop before exiting.
    pub fn can_go_back(&self) -> bool {
        self.can_go_back_in(self.form_factor == FormFactor::Mobile)
    }

    /// Viewport-aware [`Self::can_go_back`] so narrow Desktop windows (`520–619 px`) also pop
    /// `narrow_page_open` back to the section list.
    pub fn can_go_back_in(&self, narrow: bool) -> bool {
        if self.confirm.is_some() {
            return true;
        }
        if self.mode == AppMode::Import {
            return !self.import.importing;
        }
        if self.mode == AppMode::Configurator {
            if self.sub != SubPage::None {
                return true;
            }
            if narrow && self.narrow_page_open {
                return true;
            }
        }
        false
    }

    /// Handles a Back press / Escape key. Returns `true` if consumed by closing a dialog,
    /// popping a sub-page, cancelling an in-progress import preview, or returning to the
    /// narrow/mobile home list; `false` if the host activity should finish or move to back.
    pub fn handle_back(&mut self) -> bool {
        self.handle_back_in(self.form_factor == FormFactor::Mobile)
    }

    /// Viewport-aware [`Self::handle_back`].
    pub fn handle_back_in(&mut self, narrow: bool) -> bool {
        if self.confirm.is_some() {
            self.confirm = None;
            return true;
        }
        if self.mode == AppMode::Import {
            if !self.import.importing {
                self.emit(UiEvent::ImportCancel);
                return true;
            }
            return false;
        }
        if self.mode == AppMode::Configurator {
            match self.sub {
                SubPage::License(_) => {
                    self.sub = SubPage::Credits;
                    return true;
                }
                SubPage::None => {}
                _ => {
                    self.sub = SubPage::None;
                    return true;
                }
            }
            if narrow && self.narrow_page_open {
                self.narrow_page_open = false;
                return true;
            }
        }
        false
    }

    /// Resets `login_check` or `setup.sync_check` (and bumps their check generations so in-flight
    /// checks are discarded) whenever the user edits any credential field.
    pub fn track_credential_edits(&mut self) {
        let login_rev = self.edit_login_password.revision();
        if self.edit_login_server.text != self.last_login_inputs.0
            || self.edit_login_user.text != self.last_login_inputs.1
            || login_rev != self.last_login_inputs.2
        {
            self.last_login_inputs.0.clear();
            self.last_login_inputs
                .0
                .push_str(&self.edit_login_server.text);
            self.last_login_inputs.1.clear();
            self.last_login_inputs
                .1
                .push_str(&self.edit_login_user.text);
            self.last_login_inputs.2 = login_rev;
            self.login_check_gen = self.login_check_gen.wrapping_add(1);
            self.login_check = SyncCheck::None;
            self.login_invalid = false;
        }
        let setup_rev = self.setup.edit_sync_password.revision();
        if self.setup.edit_sync_server.text != self.setup.last_sync_inputs.0
            || self.setup.edit_sync_user.text != self.setup.last_sync_inputs.1
            || setup_rev != self.setup.last_sync_inputs.2
        {
            self.setup.last_sync_inputs.0.clear();
            self.setup
                .last_sync_inputs
                .0
                .push_str(&self.setup.edit_sync_server.text);
            self.setup.last_sync_inputs.1.clear();
            self.setup
                .last_sync_inputs
                .1
                .push_str(&self.setup.edit_sync_user.text);
            self.setup.last_sync_inputs.2 = setup_rev;
            self.setup.sync_check_gen = self.setup.sync_check_gen.wrapping_add(1);
            self.setup.sync_check = SyncCheck::None;
        }
    }

    /// Toggles Configurator login password visibility without resetting validation or sign-in
    /// status (`SecretInput::toggle_visibility` bumps `revision()`).
    pub fn toggle_login_password_visibility(&mut self) {
        self.track_credential_edits();
        self.edit_login_password.toggle_visibility();
        self.last_login_inputs.2 = self.edit_login_password.revision();
    }

    /// Toggles Setup wizard sync password visibility without resetting `setup.sync_check`
    /// (`SecretInput::toggle_visibility` bumps `revision()`).
    pub fn toggle_setup_password_visibility(&mut self) {
        self.track_credential_edits();
        self.setup.edit_sync_password.toggle_visibility();
        self.setup.last_sync_inputs.2 = self.setup.edit_sync_password.revision();
    }

    /// Rich deterministic demo state for visual previews and headless unit tests.
    pub fn demo(form_factor: FormFactor, locale: Locale, page: Page) -> Self {
        let mut s = Self::new(form_factor, locale);
        s.langs_ready = true;
        s.page = page;
        s.page_size = 6;
        s.fuzzy = vec![
            FuzzyItem {
                label: "zh ↔ z".into(),
                on: true,
            },
            FuzzyItem {
                label: "ch ↔ c".into(),
                on: false,
            },
            FuzzyItem {
                label: "sh ↔ s".into(),
                on: true,
            },
            FuzzyItem {
                label: "n ↔ l".into(),
                on: false,
            },
            FuzzyItem {
                label: "in ↔ ing".into(),
                on: true,
            },
            FuzzyItem {
                label: "en ↔ eng".into(),
                on: false,
            },
        ];
        s.zh_words = vec![
            ZhWordItem {
                word: "小明".into(),
                code: "xiaoming".into(),
            },
            ZhWordItem {
                word: "张伟".into(),
                code: "zhangwei".into(),
            },
            ZhWordItem {
                word: "野餐键盘".into(),
                code: "yecanjianpan".into(),
            },
        ];
        s.ja_words = vec![
            JaWordItem {
                reading: "せぶ".into(),
                word: "SebType".into(),
                pos: 1,
                raw_pos: None,
            },
            JaWordItem {
                reading: "もふ".into(),
                word: "モフモフ".into(),
                pos: 0,
                raw_pos: None,
            },
            JaWordItem {
                reading: "ぴくにっく".into(),
                word: "ピクニック".into(),
                pos: 0,
                raw_pos: None,
            },
        ];
        s.sync_on = true;
        s.sync_status = SyncStatus::Synced;
        s.sync_at = "2026-12-26 11:30".into();
        s.sync_server = "sync.sebb.dev".into();
        s.sync_user = "tony".into();
        s.sync_check = SyncCheck::Connected;
        s.update_status = UpdateStatus::Available;
        s.update_version = "0.8.0".into();
        s.update_installed = "0.7.0".into();
        s.update_checked = "2026-12-26 11:00".into();
        s.update_notes = vec![
            NoteLine::Heading("New".into()),
            NoteLine::Bullet(vec![
                NoteSpan {
                    text: "Unified Picnic Rune UI. ".into(),
                    bold: true,
                },
                NoteSpan {
                    text: "Crisp pixel frames and faster startup across Linux and Windows.".into(),
                    bold: false,
                },
            ]),
            NoteLine::Bullet(vec![
                NoteSpan {
                    text: "Wubi 86 & Pinyin side by side. ".into(),
                    bold: true,
                },
                NoteSpan {
                    text: "Toggle 中文（拼音）and 中文（五笔）independently.".into(),
                    bold: false,
                },
            ]),
            NoteLine::Heading("Fixed".into()),
            NoteLine::Bullet(vec![NoteSpan {
                text: "Regional CJK glyph selection for 简体中文, 繁體中文, and 日本語.".into(),
                bold: false,
            }]),
        ];
        s.release_history = vec![
            ReleaseNoteEntry {
                version: "0.8.0".into(),
                lines: s.update_notes.clone(),
            },
            ReleaseNoteEntry {
                version: "0.7.0".into(),
                lines: vec![
                    NoteLine::Heading("New".into()),
                    NoteLine::Bullet(vec![
                        NoteSpan {
                            text: "Standalone native engines on Linux and Windows. ".into(),
                            bold: true,
                        },
                        NoteSpan {
                            text: "No Fcitx5, Rime, or Mozc background services required.".into(),
                            bold: false,
                        },
                    ]),
                    NoteLine::Heading("Fixed".into()),
                    NoteLine::Bullet(vec![NoteSpan {
                        text: "Preserved personal words and learned rankings during in-place upgrades."
                            .into(),
                        bold: false,
                    }]),
                ],
            },
            ReleaseNoteEntry {
                version: "0.6.5".into(),
                lines: vec![
                    NoteLine::Heading("Fixed".into()),
                    NoteLine::Bullet(vec![NoteSpan {
                        text: "Smoothed candidate window placement across multi-monitor HiDPI setups."
                            .into(),
                        bold: false,
                    }]),
                ],
            },
        ];
        s.releases_page = 1;
        s.releases_has_more = true;
        s
    }
}
