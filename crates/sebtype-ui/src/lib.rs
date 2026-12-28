//! Unified cross-platform Rune UI crate (`sebtype-ui`) for SebType on Linux, Windows, and Android.
//!
//! Adopts SebChat `v0.10.2`'s Picnic design system with zero Slint or platform-engine dependencies.

pub mod art;
#[cfg(not(target_os = "android"))]
pub mod desktop;
pub mod i18n;
pub mod model;
pub mod screens;
pub mod theme;
pub mod widgets;

pub use rune;

#[cfg(test)]
mod tests;

use rune::{App, AppSpec};

use crate::i18n::Locale;
use crate::model::{
    AppMode, FormFactor, Page, ReadyCheck, ReadyCheckKind, SetupStep, SubPage, UiState,
};
use crate::screens::root_view;
use crate::theme::{BUNDLED_FONTS, FONT_FAMILIES};

/// Scene setup entry for [`PREVIEW_SCENES`].
pub type PreviewScene = (&'static str, fn(&mut UiState));

/// Named preview scenes exposed on [`app_spec`] for Rune `--scene` / `--snap` visual inspection.
pub const PREVIEW_SCENES: &[PreviewScene] = &[
    ("desktop-languages-en", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Languages);
    }),
    ("desktop-chinese-zh", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::ZhHans, Page::Languages);
        s.open_sub(SubPage::ZhWords);
    }),
    ("desktop-japanese-ja", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::Ja, Page::Languages);
        s.open_sub(SubPage::JaWords);
    }),
    ("desktop-keyboard-en", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Keyboard);
    }),
    ("desktop-theme-en", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Theme);
    }),
    ("desktop-privacy-en", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Privacy);
    }),
    ("desktop-sync-en", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Sync);
    }),
    ("desktop-about-en", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::En, Page::About);
    }),
    ("desktop-setup-picnic", |s| {
        *s = UiState::new_setup(FormFactor::Desktop, Locale::En);
        s.setup.step = SetupStep::Common;
        s.setup.picnic = true;
        s.setup.page_size = 6;
    }),
    ("desktop-setup-plain", |s| {
        *s = UiState::new_setup(FormFactor::Desktop, Locale::En);
        s.setup.step = SetupStep::Common;
        s.setup.picnic = false;
        s.setup.page_size = 6;
    }),
    ("desktop-setup-ready", |s| {
        *s = UiState::new_setup(FormFactor::Desktop, Locale::En);
        s.setup.step = SetupStep::Ready;
        s.setup.ready = false;
        s.setup.ready_checks = vec![
            ReadyCheck {
                kind: ReadyCheckKind::LinuxImRunning,
                ok: true,
                own: false,
                file: String::new(),
                line: 0,
                text: String::new(),
            },
            ReadyCheck {
                kind: ReadyCheckKind::ConflictingImModule,
                ok: false,
                own: true,
                file: "~/.profile".into(),
                line: 1,
                text: "export GTK_IM_MODULE=fcitx".into(),
            },
            ReadyCheck {
                kind: ReadyCheckKind::SessionEnvLogin,
                ok: false,
                own: false,
                file: String::new(),
                line: 0,
                text: String::new(),
            },
        ];
    }),
    ("mobile-narrow-en", |s| {
        *s = UiState::demo(FormFactor::Mobile, Locale::En, Page::Languages);
        s.narrow_page_open = true;
    }),
    ("mobile-list-en", |s| {
        *s = UiState::demo(FormFactor::Mobile, Locale::En, Page::Languages);
        s.narrow_page_open = false;
    }),
    ("desktop-sync-login-masked", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Sync);
        s.open_sub(SubPage::SyncLogin);
        s.edit_login_server = rune::TextEdit::new("https://sync.example.com");
        s.edit_login_user = rune::TextEdit::new("alice");
        s.edit_login_password = rune::SecretInput::new("hunter2-picnic");
        s.track_credential_edits();
    }),
    ("desktop-sync-login-revealed", |s| {
        *s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Sync);
        s.open_sub(SubPage::SyncLogin);
        s.edit_login_server = rune::TextEdit::new("https://sync.example.com");
        s.edit_login_user = rune::TextEdit::new("alice");
        s.edit_login_password = rune::SecretInput::new("hunter2-picnic");
        s.track_credential_edits();
        s.toggle_login_password_visibility();
    }),
    ("desktop-setup-sync-picnic-masked", |s| {
        *s = UiState::new_setup(FormFactor::Desktop, Locale::En);
        s.setup.step = SetupStep::Sync;
        s.setup.picnic = true;
        s.setup.edit_sync_server = rune::TextEdit::new("https://sync.example.com");
        s.setup.edit_sync_user = rune::TextEdit::new("alice");
        s.setup.edit_sync_password = rune::SecretInput::new("hunter2-picnic");
        s.track_credential_edits();
    }),
    ("desktop-setup-sync-picnic-revealed", |s| {
        *s = UiState::new_setup(FormFactor::Desktop, Locale::En);
        s.setup.step = SetupStep::Sync;
        s.setup.picnic = true;
        s.setup.edit_sync_server = rune::TextEdit::new("https://sync.example.com");
        s.setup.edit_sync_user = rune::TextEdit::new("alice");
        s.setup.edit_sync_password = rune::SecretInput::new("hunter2-picnic");
        s.track_credential_edits();
        s.toggle_setup_password_visibility();
    }),
    ("desktop-setup-sync-plain-masked", |s| {
        *s = UiState::new_setup(FormFactor::Desktop, Locale::En);
        s.setup.step = SetupStep::Sync;
        s.setup.picnic = false;
        s.setup.edit_sync_server = rune::TextEdit::new("https://sync.example.com");
        s.setup.edit_sync_user = rune::TextEdit::new("alice");
        s.setup.edit_sync_password = rune::SecretInput::new("hunter2-plain");
        s.track_credential_edits();
    }),
    ("desktop-setup-sync-plain-revealed", |s| {
        *s = UiState::new_setup(FormFactor::Desktop, Locale::En);
        s.setup.step = SetupStep::Sync;
        s.setup.picnic = false;
        s.setup.edit_sync_server = rune::TextEdit::new("https://sync.example.com");
        s.setup.edit_sync_user = rune::TextEdit::new("alice");
        s.setup.edit_sync_password = rune::SecretInput::new("hunter2-plain");
        s.track_credential_edits();
        s.toggle_setup_password_visibility();
    }),
    ("mobile-setup-sync-picnic-masked", |s| {
        *s = UiState::new_setup(FormFactor::Mobile, Locale::En);
        s.langs_ready = true;
        s.setup.android_enabled = true;
        s.setup.android_chosen = true;
        s.setup.android_common_passed = true;
        s.setup.step = SetupStep::Sync;
        s.setup.picnic = true;
        s.setup.edit_sync_server = rune::TextEdit::new("https://sync.example.com");
        s.setup.edit_sync_user = rune::TextEdit::new("alice");
        s.setup.edit_sync_password = rune::SecretInput::new("hunter2-mobile");
        s.track_credential_edits();
    }),
    ("mobile-setup-sync-picnic-revealed", |s| {
        *s = UiState::new_setup(FormFactor::Mobile, Locale::En);
        s.langs_ready = true;
        s.setup.android_enabled = true;
        s.setup.android_chosen = true;
        s.setup.android_common_passed = true;
        s.setup.step = SetupStep::Sync;
        s.setup.picnic = true;
        s.setup.edit_sync_server = rune::TextEdit::new("https://sync.example.com");
        s.setup.edit_sync_user = rune::TextEdit::new("alice");
        s.setup.edit_sync_password = rune::SecretInput::new("hunter2-mobile");
        s.track_credential_edits();
        s.toggle_setup_password_visibility();
    }),
];

/// Builds a configured [`AppSpec<UiState>`] bundling SebType's Picnic TTF fonts (`Rubik`,
/// `Pixelify Sans`, `Jersey 10`) with locale-aware CJK OS fallback and named preview scenes.
pub fn app_spec(title: &'static str, size: (f32, f32)) -> AppSpec<UiState> {
    let mut spec = AppSpec::new(title, size, UiState::default, root_view);
    spec.min_size = Some((360.0, 440.0));
    spec.fonts = BUNDLED_FONTS;
    spec.families = FONT_FAMILIES;
    spec.scenes = PREVIEW_SCENES;
    spec
}

/// Builds a complete Rune [`App<UiState>`] configured for Configurator or Setup Wizard.
///
/// On desktop, enables frameless Picnic chrome (with `opaque_chrome` falling back cleanly to
/// `transparent(false)` on Windows RDP/software sessions, #471), configures Windows 11 DWM square
/// corners / borderless styling and the native app/taskbar icon, and disables `single_instance_dbus`
/// so SebType's own D-Bus services never conflict.
pub fn build_app(mut initial: UiState, size: (f32, f32), app_id: &str) -> App<UiState> {
    let t = i18n::Strs::new(initial.locale);
    let title = match initial.mode {
        AppMode::Configurator => t.tr("SebType Configurator", "SebType 设置", "SebType 設定"),
        AppMode::Setup => t.tr("SebType Setup", "SebType 安装向导", "SebType セットアップ"),
        AppMode::Import => t.tr("Import", "导入", "インポート"),
    };
    let min_size = match (initial.form_factor, initial.mode) {
        (FormFactor::Mobile, _) => (360.0, 480.0),
        (FormFactor::Desktop, AppMode::Setup) => (560.0, 560.0),
        (FormFactor::Desktop, AppMode::Configurator | AppMode::Import) => (520.0, 460.0),
    };
    #[cfg(not(target_os = "android"))]
    let opaque_chrome = initial.opaque_chrome;
    #[cfg(not(target_os = "android"))]
    desktop::configure_app_icon();
    initial.track_credential_edits();

    let mut spec = app_spec(title, size);
    spec.min_size = Some(min_size);
    let app = App::new_with(spec, move || initial).app_id(app_id);

    #[cfg(not(target_os = "android"))]
    let app = app
        .window_options(desktop::window_options(min_size, opaque_chrome))
        .on_window(desktop::apply_windows_chrome)
        .resize_edges(rune::ResizeEdges::Never)
        .single_instance_dbus(false);

    app
}
