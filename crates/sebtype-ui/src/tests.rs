//! Headless UI, navigation, IME composition, responsive layout, Setup Wizard, chrome, and
//! localization tests running via `App::headless_runtime` (zero display server required).

use rune::a11y::Action as A11yAction;
use rune::{Clause, Env, Ime, Key, KeyEvent, Mods, Runtime, SecretInput, TextEdit};

use crate::build_app;
use crate::i18n::{CATALOG, Locale, tr_by_en};
use crate::model::{
    ConfirmDialog, FormFactor, LangId, Page, ReadyCheck, ReadyCheckKind, SetupStep, SubPage,
    SyncCheck, UiEvent, UiState,
};

fn headless(state: UiState, size: (f32, f32), scale: f32) -> Runtime<UiState> {
    let mut rt = build_app(state, size, "sebtype-configurator")
        .headless_runtime(size, Env::new(false, scale));
    rt.frame(0.0);
    rt
}

fn click(rt: &mut Runtime<UiState>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("expected element key {key:?} to be present"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    rt.frame(0.35);
}

#[test]
fn i18n_catalog_is_complete_and_placeholders_match() {
    assert!(CATALOG.len() > 140, "expected full catalog");
    for &(en, zh, ja) in CATALOG {
        assert!(!en.is_empty(), "empty English key");
        assert!(!zh.is_empty(), "missing zh translation for {en:?}");
        assert!(!ja.is_empty(), "missing ja translation for {en:?}");
        let en_ph = en.matches("{}").count();
        assert_eq!(
            zh.matches("{}").count(),
            en_ph,
            "zh placeholder mismatch for {en:?}: {zh:?}"
        );
        assert_eq!(
            ja.matches("{}").count(),
            en_ph,
            "ja placeholder mismatch for {en:?}: {ja:?}"
        );
        assert_eq!(tr_by_en(Locale::ZhHans, en), zh);
        assert_eq!(tr_by_en(Locale::Ja, en), ja);
    }
    assert_eq!(Locale::from_tag("en_US.UTF-8"), Locale::En);
    assert_eq!(Locale::from_tag("zh_CN.UTF-8"), Locale::ZhHans);
    assert_eq!(Locale::from_tag("zh_TW.UTF-8"), Locale::ZhHant);
    assert_eq!(Locale::from_tag("zh-Hant"), Locale::ZhHant);
    assert_eq!(Locale::from_tag("ja_JP.UTF-8"), Locale::Ja);
    assert_eq!(Locale::ZhHant.bcp47(), "zh-Hant");
    assert_eq!(Locale::Ja.bcp47(), "ja");
}

#[test]
fn configurator_pages_subpages_and_confirm_modals() {
    let mut rt = headless(
        UiState::demo(FormFactor::Desktop, Locale::En, Page::Languages),
        (980.0, 700.0),
        2.0,
    );
    assert!(rt.presented("window-body").is_some());
    assert!(rt.presented("window-edges").is_some());
    assert!(rt.presented("desktop-titlebar").is_some());
    assert!(rt.presented("configurator-sidebar").is_some());
    assert!(rt.presented("languages-list-card").is_some());

    // Toggle Wubi 86 on -> emits SetLang for index 3
    assert!(rt.accessibility_action("lang-switch-wb", A11yAction::Click, None));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.langs[3].on);
    assert!(
        rt.state
            .events
            .contains(&UiEvent::SetLang { index: 3, on: true })
    );

    // Reorder language via up button -> emits MoveLang
    click(&mut rt, "lang-up-zh");
    assert_eq!(rt.state.langs[0].id, "zh");
    assert!(
        rt.state
            .events
            .contains(&UiEvent::MoveLang { from: 1, to: 0 })
    );

    // Navigate to Fuzzy Pinyin subpage (below the initial scroll fold -> invoke via a11y) and back
    assert!(rt.accessibility_action("nav-fuzzy-pinyin", A11yAction::Click, None));
    rt.frame(0.35);
    assert_eq!(rt.state.sub, SubPage::FuzzyPinyin);
    assert!(rt.presented("fuzzy-card").is_some());
    click(&mut rt, "subpage-back");
    assert_eq!(rt.state.sub, SubPage::None);

    // Navigate to Keyboard, Theme, Privacy, Sync, About
    click(&mut rt, "nav-keyboard");
    assert_eq!(rt.state.page, Page::Keyboard);
    assert!(rt.presented("keyboard-candidates-card").is_some());
    click(&mut rt, "kb-font-inc");
    assert_eq!(rt.state.font_size, 15);
    assert!(rt.state.events.contains(&UiEvent::CandidatesChanged));

    click(&mut rt, "nav-theme");
    assert_eq!(rt.state.page, Page::Theme);
    click(&mut rt, "theme-choice-system");
    assert!(!rt.state.picnic);
    assert!(rt.state.events.contains(&UiEvent::ThemeChanged));

    click(&mut rt, "nav-privacy");
    assert_eq!(rt.state.page, Page::Privacy);
    click(&mut rt, "privacy-forget-wb");
    assert_eq!(rt.state.confirm, Some(ConfirmDialog::Forget(LangId::Wb)));
    assert!(rt.presented("confirm-modal-card").is_some());
    // Escape closes confirmation modal
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    rt.frame(0.2);
    assert_eq!(rt.state.confirm, None);
    // Confirming Forget emits Forget(LangId::Zh)
    click(&mut rt, "privacy-forget-zh");
    click(&mut rt, "confirm-modal-confirm");
    assert!(rt.state.events.contains(&UiEvent::Forget(LangId::Zh)));

    click(&mut rt, "nav-sync");
    assert_eq!(rt.state.page, Page::Sync);
    assert!(rt.state.events.contains(&UiEvent::OpenedSyncPage));
    assert!(rt.presented("sync-main-card").is_some());
    click(&mut rt, "sync-open-login");
    assert_eq!(rt.state.sub, SubPage::SyncLogin);
    assert!(rt.presented("sync-login-card").is_some());

    click(&mut rt, "nav-about");
    assert_eq!(rt.state.page, Page::About);
    assert!(rt.state.events.contains(&UiEvent::OpenedAboutPage));
    assert!(rt.presented("about-hero-card").is_some());
    assert!(rt.presented("about-update-notes").is_some());
    assert!(rt.presented("about-changelog-card").is_some());
    assert_eq!(crate::i18n::Strs::lang_name("zh"), "中文（拼音）");
    assert_eq!(crate::i18n::Strs::lang_name("wb"), "中文（五笔）");
    rt.accessibility_action("about-load-more-releases", A11yAction::Click, None);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.events.contains(&UiEvent::LoadMoreReleases));
}

#[test]
fn ime_preedit_clauses_and_commit_work_in_personal_words_input() {
    let mut s = UiState::demo(FormFactor::Desktop, Locale::Ja, Page::Languages);
    s.open_sub(SubPage::JaWords);
    let mut rt = headless(s, (980.0, 700.0), 2.0);

    let (x, y) = rt.find("ja-add-reading").expect("ja-add-reading input");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);

    let ime_area = rt.window_ime_area();
    assert!(
        ime_area.is_some(),
        "focused Personal Words text_input must publish IME cursor area"
    );
    assert!(ime_area.unwrap()[3] > 0.0);

    // Send Japanese preedit with target clause and commit
    let preedit = "せぶたいぷ";
    let split = "せぶ".len();
    rt.ime(Ime::Preedit(
        preedit.to_string(),
        Some((split, preedit.len())),
        vec![
            Clause::new(0..split),
            Clause::new(split..preedit.len()).target(),
        ],
    ));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.edit_ja_add_reading.preedit().map(|(s, _)| s),
        Some(preedit)
    );
    assert_eq!(rt.state.edit_ja_add_reading.preedit_clauses().len(), 2);
    assert!(rt.state.edit_ja_add_reading.preedit_clauses()[1].is_target());

    rt.ime(Ime::Commit("せぶたいぷ".to_string()));
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.edit_ja_add_reading.is_composing());
    assert_eq!(rt.state.edit_ja_add_reading.text, "せぶたいぷ");

    // Focus word field and commit kanji
    let (wx, wy) = rt.find("ja-add-word").expect("ja-add-word input");
    rt.pointer_down(wx, wy);
    rt.pointer_up(wx, wy);
    rt.frame(1.0 / 60.0);
    rt.ime(Ime::Commit("背豚入力".to_string()));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.edit_ja_add_word.text, "背豚入力");

    click(&mut rt, "ja-add-btn");
    assert!(rt.state.events.iter().any(|e| matches!(
        e,
        UiEvent::AddJaWord { reading, word, pos: 0 } if reading == "せぶたいぷ" && word == "背豚入力"
    )));
}

#[test]
fn setup_wizard_plain_preview_sync_busy_and_ready_checks() {
    let mut s = UiState::new_setup(FormFactor::Desktop, Locale::En);
    s.setup.step = SetupStep::Common;
    let mut rt = headless(s, (640.0, 620.0), 2.0);
    assert!(rt.presented("setup-common-card").is_some());
    assert!(!rt.state.is_plain());

    // Switch to System style -> live switches wizard into plain mode (#471)
    click(&mut rt, "setup-theme-1");
    assert!(!rt.state.setup.picnic);
    assert!(rt.state.is_plain());

    // Switch back to Picnic
    click(&mut rt, "setup-theme-0");
    assert!(rt.state.setup.picnic);
    assert!(!rt.state.is_plain());

    // Sync step: fields become disabled while sync_busy is true (#631)
    rt.update(|st, _| {
        st.setup.step = SetupStep::Sync;
        st.setup.edit_sync_server = TextEdit::new("sync.example.com");
        st.setup.edit_sync_user = TextEdit::new("alice");
        st.setup.edit_sync_password = SecretInput::new("secret");
        st.setup.sync_busy = true;
    });
    rt.frame(0.35);
    assert!(rt.presented("setup-sync-card").is_some());
    // Clicking submit while busy must NOT emit SetupSaveSync
    rt.state.events.clear();
    click(&mut rt, "setup-sync-submit");
    assert!(rt.state.events.is_empty());

    // Ready step with failed check renders Fix button & emits SetupFix(0)
    rt.update(|st, _| {
        st.setup.sync_busy = false;
        st.setup.sync_check = SyncCheck::None;
        st.setup.step = SetupStep::Ready;
        st.setup.ready = false;
        st.setup.ready_checks = vec![ReadyCheck {
            kind: ReadyCheckKind::LinuxImRunning,
            ok: false,
            own: false,
            file: String::new(),
            line: 0,
            text: String::new(),
        }];
    });
    rt.frame(0.35);
    click(&mut rt, "setup-check-fix-0");
    assert!(rt.state.events.contains(&UiEvent::SetupFix(0)));
}

#[test]
fn desktop_chrome_maximized_opaque_and_mobile_narrow_navigation() {
    // Opaque RDP fallback mode keeps WindowBody & TitleBar without transparent drop shadow
    let mut s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Languages);
    s.opaque_chrome = true;
    let mut rt = headless(s, (900.0, 640.0), 1.0);
    assert!(rt.presented("window-body").is_some());
    assert!(rt.presented("window-edges").is_some());
    assert!(rt.presented("desktop-titlebar").is_some());

    // Maximizing removes outer resize edges cleanly
    rt.set_maximized(true);
    rt.frame(1.0 / 60.0);
    assert!(rt.presented("window-edges").is_none());
    let (tb_rect, _) = rt
        .presented("desktop-titlebar")
        .expect("maximized titlebar");
    assert!(tb_rect[0].abs() < 0.5 && tb_rect[1].abs() < 0.5);
    assert!((tb_rect[2] - 900.0).abs() < 1.0);

    // Mobile narrow layout stacks section list -> page -> back with zero desktop chrome
    let mut m = UiState::demo(FormFactor::Mobile, Locale::En, Page::Languages);
    m.narrow_page_open = false;
    let mut mrt = headless(m, (412.0, 860.0), 2.0);
    assert!(mrt.presented("desktop-titlebar").is_none());
    assert!(mrt.presented("window-body").is_none());
    assert!(mrt.presented("configurator-sidebar").is_some());
    click(&mut mrt, "nav-sync");
    assert!(mrt.state.narrow_page_open);
    assert!(mrt.presented("sync-main-card").is_some());
    click(&mut mrt, "configurator-back");
    assert!(!mrt.state.narrow_page_open);
}

#[test]
fn credential_revision_word_filter_reset_ipv6_and_mobile_touch_targets() {
    let mut s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Languages);
    s.edit_zh_query = TextEdit::new("stale-zh");
    s.edit_ja_query = TextEdit::new("stale-ja");
    s.open_sub(SubPage::ZhWords);
    assert!(s.edit_zh_query.text.is_empty());
    s.open_sub(SubPage::JaWords);
    assert!(s.edit_ja_query.text.is_empty());

    // Same-length password edit still resets login_check and bumps login_check_gen via revision()
    s.open_sub(SubPage::SyncLogin);
    s.edit_login_password.replace_str("aaaa");
    s.track_credential_edits();
    s.login_check = SyncCheck::LoginFailed;
    let gen_before = s.login_check_gen;
    s.edit_login_password.replace_str("bbbb");
    s.track_credential_edits();
    assert_eq!(s.login_check, SyncCheck::None);
    assert_ne!(s.login_check_gen, gen_before);

    // normalize_sync_server delegates to sebtype-client (supporting IPv6 literals)
    assert_eq!(
        crate::model::normalize_sync_server("http://[::1]:8080/").as_deref(),
        Some("http://[::1]:8080")
    );
    assert!(crate::model::normalize_sync_server("http://example.com").is_none());

    // Mobile interactive buttons meet >= 44px minimum touch target height
    let mut m = UiState::demo(FormFactor::Mobile, Locale::En, Page::Languages);
    m.narrow_page_open = true;
    let mrt = headless(m, (412.0, 860.0), 2.0);
    for key in ["configurator-back", "lang-down-en", "zh-script-0"] {
        let (rect, _) = mrt
            .presented(key)
            .unwrap_or_else(|| panic!("expected mobile control {key}"));
        assert!(
            rect[3] >= 44.0 - 0.5,
            "mobile control {key} height {:.1} < 44px",
            rect[3]
        );
    }

    // Mobile setup wizard 5-step progression and Android Import screen
    let mut ms = UiState::new_setup(FormFactor::Mobile, Locale::En);
    ms.langs_ready = true;
    let mut msrt = headless(ms, (412.0, 860.0), 2.0);
    assert!(msrt.presented("mobile-setup-enable").is_some());
    click(&mut msrt, "mobile-setup-enable");
    assert!(msrt.state.events.contains(&UiEvent::SetupEnableKeyboard));
    msrt.update(|st, _| st.setup.android_enabled = true);
    msrt.frame(0.1);
    assert!(msrt.presented("mobile-setup-choose").is_some());
    msrt.update(|st, _| st.setup.android_chosen = true);
    msrt.frame(0.1);
    assert!(msrt.presented("mobile-setup-langs-card").is_some());
    click(&mut msrt, "mobile-setup-continue");
    assert!(msrt.presented("setup-sync-skip").is_some());
    click(&mut msrt, "setup-sync-skip");
    assert!(msrt.presented("mobile-tips-card").is_some());
    click(&mut msrt, "mobile-setup-done");
    assert!(msrt.state.events.contains(&UiEvent::SetupFinish));

    // Narrow Desktop window (560px) Back button clears narrow_page_open cleanly
    let mut nd = UiState::demo(FormFactor::Desktop, Locale::En, Page::Languages);
    nd.narrow_page_open = true;
    let mut ndrt = headless(nd, (560.0, 680.0), 1.0);
    assert!(ndrt.presented("configurator-back").is_some());
    click(&mut ndrt, "configurator-back");
    assert!(!ndrt.state.narrow_page_open);

    // AppMode::Import Back cancels preview (unless already importing)
    let mut imp = UiState::new(FormFactor::Mobile, Locale::En);
    imp.mode = crate::model::AppMode::Import;
    assert!(imp.can_go_back());
    assert!(imp.handle_back());
    assert!(imp.events.contains(&UiEvent::ImportCancel));
    imp.import.importing = true;
    assert!(!imp.can_go_back());
}

#[test]
fn configurator_audit_regressions() {
    // 1. Desktop sidebar hides update dot when updates_enabled is false.
    let mut disabled = UiState::demo(FormFactor::Desktop, Locale::En, Page::Languages);
    disabled.updates_enabled = false;
    disabled.update_status = crate::model::UpdateStatus::Available;
    let rt = headless(disabled, (980.0, 700.0), 1.0);
    assert!(rt.presented("nav-updates-dot").is_none());

    // 2. Desktop subpage-back steps License -> Credits via handle_back_in(false).
    let mut lic = UiState::demo(FormFactor::Desktop, Locale::En, Page::About);
    lic.open_sub(SubPage::License(0));
    let mut rt = headless(lic, (980.0, 700.0), 1.0);
    click(&mut rt, "subpage-back");
    assert_eq!(rt.state.sub, SubPage::Credits);

    // 3. Confirm modal fits narrow mobile viewports without clipping past 360px.
    let mut modal = UiState::demo(FormFactor::Mobile, Locale::En, Page::Privacy);
    modal.narrow_page_open = true;
    modal.confirm = Some(ConfirmDialog::Forget(LangId::Zh));
    let rt = headless(modal, (360.0, 720.0), 1.0);
    let (rect, _) = rt
        .presented("confirm-modal-card")
        .expect("confirm-modal-card presented");
    assert!(
        rect[0] >= 0.0 && rect[0] + rect[2] <= 360.0 + 0.5,
        "modal clipped: rect={rect:?}"
    );

    // 4. About page renders releases_error and retry clears it & emits LoadMoreReleases.
    let mut about = UiState::demo(FormFactor::Desktop, Locale::En, Page::About);
    about.release_history.clear();
    about.update_notes.clear();
    about.releases_has_more = true;
    about.releases_loading = false;
    about.releases_error = "network down".into();
    let mut rt = headless(about, (980.0, 700.0), 1.0);
    assert!(rt.presented("about-releases-error").is_some());
    assert!(rt.accessibility_action("about-retry-releases", A11yAction::Click, None));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.releases_error.is_empty());
    assert!(rt.state.releases_loading);
    assert!(rt.state.events.contains(&UiEvent::LoadMoreReleases));
}

#[test]
fn password_visibility_toggle_preserves_checks_and_respects_disabled() {
    // Configurator -> Sync & backup login password
    let mut s = UiState::demo(FormFactor::Desktop, Locale::En, Page::Sync);
    s.open_sub(SubPage::SyncLogin);
    s.edit_login_server = TextEdit::new("https://sync.example.com");
    s.edit_login_user = TextEdit::new("alice");
    s.edit_login_password = SecretInput::new("hunter2!");
    s.track_credential_edits();
    s.login_check = SyncCheck::LoginFailed;
    let login_gen = s.login_check_gen;
    s.login_invalid = true;

    let mut rt = headless(s, (980.0, 700.0), 2.0);
    assert!(!rt.state.edit_login_password.is_revealed());
    assert!(rt.presented("sync-login-password").is_some());
    assert!(rt.presented("sync-login-password-toggle").is_some());

    // Focus password field, then click toggle: focus stays on password field (preserve_focus_on_press)
    click(&mut rt, "sync-login-password");
    assert!(rt.state.edit_login_password.is_focused());

    // Hidden -> Revealed preserves login_check, login_check_gen, login_invalid, and focus
    click(&mut rt, "sync-login-password-toggle");
    assert!(rt.state.edit_login_password.is_revealed());
    assert!(rt.state.edit_login_password.is_focused());
    rt.update(|st, _| st.track_credential_edits());
    assert_eq!(rt.state.login_check, SyncCheck::LoginFailed);
    assert_eq!(rt.state.login_check_gen, login_gen);
    assert!(rt.state.login_invalid);

    // Revealed -> Hidden preserves login_check, login_check_gen, login_invalid, and focus
    click(&mut rt, "sync-login-password-toggle");
    assert!(!rt.state.edit_login_password.is_revealed());
    assert!(rt.state.edit_login_password.is_focused());
    rt.update(|st, _| st.track_credential_edits());
    assert_eq!(rt.state.login_check, SyncCheck::LoginFailed);
    assert_eq!(rt.state.login_check_gen, login_gen);
    assert!(rt.state.login_invalid);

    // Desktop Setup wizard -> Account sync password
    let mut ss = UiState::new_setup(FormFactor::Desktop, Locale::En);
    ss.setup.step = SetupStep::Sync;
    ss.setup.edit_sync_server = TextEdit::new("https://sync.example.com");
    ss.setup.edit_sync_user = TextEdit::new("bob");
    ss.setup.edit_sync_password = SecretInput::new("s3cr3t!");
    ss.track_credential_edits();
    ss.setup.sync_check = SyncCheck::LoginFailed;
    let setup_gen = ss.setup.sync_check_gen;

    let mut srt = headless(ss, (660.0, 650.0), 2.0);
    assert!(!srt.state.setup.edit_sync_password.is_revealed());
    assert!(srt.presented("setup-sync-password").is_some());
    assert!(srt.presented("setup-sync-password-toggle").is_some());

    click(&mut srt, "setup-sync-password");
    assert!(srt.state.setup.edit_sync_password.is_focused());
    click(&mut srt, "setup-sync-password-toggle");
    assert!(srt.state.setup.edit_sync_password.is_revealed());
    assert!(srt.state.setup.edit_sync_password.is_focused());
    srt.update(|st, _| st.track_credential_edits());
    assert_eq!(srt.state.setup.sync_check, SyncCheck::LoginFailed);
    assert_eq!(srt.state.setup.sync_check_gen, setup_gen);

    // Disabled state (sync_busy = true) prevents toggling
    srt.update(|st, _| st.setup.sync_busy = true);
    srt.frame(0.1);
    click(&mut srt, "setup-sync-password-toggle");
    assert!(srt.state.setup.edit_sync_password.is_revealed());

    // Mobile Setup wizard -> Account sync password toggle target size >= 44px
    let mut ms = UiState::new_setup(FormFactor::Mobile, Locale::En);
    ms.langs_ready = true;
    ms.setup.android_enabled = true;
    ms.setup.android_chosen = true;
    ms.setup.android_common_passed = true;
    ms.setup.step = SetupStep::Sync;
    ms.setup.edit_sync_password = SecretInput::new("mob-secret");
    let mut mrt = headless(ms, (412.0, 860.0), 2.0);
    assert!(!mrt.state.setup.edit_sync_password.is_revealed());
    let (rect, _) = mrt
        .presented("setup-sync-password-toggle")
        .expect("mobile setup toggle");
    assert!(
        rect[2] >= crate::theme::metrics::MOBILE_TOUCH_MIN - 0.5
            && rect[3] >= crate::theme::metrics::MOBILE_TOUCH_MIN - 0.5,
        "mobile setup toggle too small: {}x{}",
        rect[2],
        rect[3]
    );
    click(&mut mrt, "setup-sync-password-toggle");
    assert!(mrt.state.setup.edit_sync_password.is_revealed());

    // Mobile Configurator -> Sync login password toggle target size >= 44px
    let mut ml = UiState::demo(FormFactor::Mobile, Locale::En, Page::Sync);
    ml.narrow_page_open = true;
    ml.open_sub(SubPage::SyncLogin);
    ml.edit_login_password = SecretInput::new("mob-login-secret");
    let mut mlrt = headless(ml, (412.0, 860.0), 2.0);
    assert!(!mlrt.state.edit_login_password.is_revealed());
    let (rect, _) = mlrt
        .presented("sync-login-password-toggle")
        .expect("mobile login toggle");
    assert!(
        rect[2] >= crate::theme::metrics::MOBILE_TOUCH_MIN - 0.5
            && rect[3] >= crate::theme::metrics::MOBILE_TOUCH_MIN - 0.5,
        "mobile login toggle too small: {}x{}",
        rect[2],
        rect[3]
    );
    click(&mut mlrt, "sync-login-password-toggle");
    assert!(mlrt.state.edit_login_password.is_revealed());
}

#[test]
fn setup_wizard_fresh_install_vs_update_copy() {
    // Fresh install (installed = false, upgrade = false): no update/learned-words/phone text
    let mut fresh = UiState::new_setup(FormFactor::Desktop, Locale::En);
    fresh.setup.step = SetupStep::Welcome;
    let rt = headless(fresh, (660.0, 650.0), 1.0);
    let welcome_json = rt.a11y_json();
    assert!(welcome_json.contains("Install SebType"), "{welcome_json}");
    assert!(!welcome_json.contains("Update SebType"), "{welcome_json}");
    assert!(!welcome_json.contains("learned words"), "{welcome_json}");
    assert!(!welcome_json.contains("phone"), "{welcome_json}");

    let mut fresh_inst = UiState::new_setup(FormFactor::Desktop, Locale::En);
    fresh_inst.setup.step = SetupStep::Installing;
    let rt = headless(fresh_inst, (660.0, 650.0), 1.0);
    let inst_json = rt.a11y_json();
    assert!(inst_json.contains("Installing SebType"), "{inst_json}");
    assert!(!inst_json.contains("Updating SebType"), "{inst_json}");
    assert!(!inst_json.contains("learned words"), "{inst_json}");

    // Update mode (installed = true, upgrade = false): shows Update SebType / Updating SebType
    let mut upd = UiState::new_setup(FormFactor::Desktop, Locale::En);
    upd.setup.installed = true;
    upd.setup.step = SetupStep::Welcome;
    let rt = headless(upd, (660.0, 650.0), 1.0);
    let upd_welcome_json = rt.a11y_json();
    assert!(
        upd_welcome_json.contains("Update SebType"),
        "{upd_welcome_json}"
    );
    assert!(
        !upd_welcome_json.contains("Install SebType"),
        "{upd_welcome_json}"
    );

    let mut upd_inst = UiState::new_setup(FormFactor::Desktop, Locale::En);
    upd_inst.setup.installed = true;
    upd_inst.setup.step = SetupStep::Installing;
    let rt = headless(upd_inst, (660.0, 650.0), 1.0);
    let upd_inst_json = rt.a11y_json();
    assert!(
        upd_inst_json.contains("Updating SebType"),
        "{upd_inst_json}"
    );
    assert!(
        !upd_inst_json.contains("Installing SebType"),
        "{upd_inst_json}"
    );
}
