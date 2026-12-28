//! 5-step SebType Setup Wizard (`Welcome` -> `Installing` -> `Common settings` -> `Account sync`
//! -> `Ready / Tips`) supporting both Picnic (`plain = false`) and System-style preview
//! (`plain = true` when the user chooses System style on Common settings, #471).

use rune::{Align, Anim, El, ScrollSpec, SecretInput, col, el, row, spacer, text};

use crate::art::icons;
use crate::i18n::{Locale, Strs};
use crate::model::{
    AndroidPrefKey, AndroidPrefValue, InstallPhase, ReadyCheck, SetupStep, SyncCheck, UiEvent,
    UiState, can_submit_sync, server_input_valid,
};
use crate::screens::ViewCtx;
use crate::screens::configurator::mobile_tips_card;
use crate::theme::{ThemeColors, metrics, motion, palette, typo};
use crate::widgets::{
    ButtonOpts, cloth_surface, heading_text, kbd_cap, pixel_button, pixel_frame,
    pixel_switch_touch, progress_bar_flex, secret_field_submit, segmented_row, settings_row,
    status_mark, tag_pill, text_field,
};

/// Step indicator pill displayed in the Setup Wizard's title bar (hidden on upgrades).
pub fn step_badge(state: &UiState) -> Option<El> {
    if state.setup.upgrade {
        return None;
    }
    let t = Strs::new(state.locale);
    let plain = state.is_plain();
    let th = ThemeColors::for_plain(plain);
    let current = (state.setup.step as i32 - state.setup.first_step as i32 + 1).max(1);
    let total = (5 - state.setup.first_step as i32).max(1);
    let label = t.fmt2(
        "Step {} of {}",
        "第 {} 步，共 {} 步",
        "ステップ {} / {}",
        &current.to_string(),
        &total.to_string(),
    );
    Some(tag_pill(&label, th.pink, th.ink, plain))
}

pub fn view(state: &UiState, ctx: &ViewCtx) -> El {
    let t = Strs::new(state.locale);
    let plain = state.is_plain();
    let narrow = ctx.layout.is_narrow();
    let mobile = ctx.layout.is_mobile();

    if mobile {
        return mobile_setup_view(state, ctx, &t);
    }

    let step_body = match state.setup.step {
        SetupStep::Welcome => welcome_step(state, &t, plain),
        SetupStep::Installing => installing_step(state, &t, plain),
        SetupStep::Common => common_step(state, &t, plain, narrow, mobile),
        SetupStep::Sync => sync_step(state, &t, plain),
        SetupStep::Ready => ready_step(state, &t, plain, mobile),
    };

    let animated = el()
        .key(format!("setup-step-{:?}-{plain}", state.setup.step))
        .w_full()
        .h_full()
        .min_h(0.0)
        .animated_changes()
        .transition(motion::screen_enter(18.0, 0.0))
        .transition_motion(motion::ENTER_TWEEN, Anim::INSTANT)
        .child(step_body.mount_whole().instant_changes());

    let outer = col()
        .key("setup-screen")
        .w_full()
        .h_full()
        .min_h(0.0)
        .pt(ctx.top_pad(18.0))
        .pb(ctx.bottom_pad(18.0))
        .pl(ctx.left_pad(20.0))
        .pr(ctx.right_pad(20.0))
        .items_center()
        .child(animated.max_w(600.0));

    cloth_surface(plain, outer)
}

// --- Step 0: Welcome ---

fn welcome_step(state: &UiState, t: &Strs, plain: bool) -> El {
    let bank = icons();
    let th = ThemeColors::for_plain(plain);
    let is_update = state.setup.installed || state.setup.upgrade;

    let (heading, lead, detail, button_label) = if is_update {
        (
            t.tr("Update SebType", "更新 SebType", "SebType をアップデート"),
            t.tr(
                "Updates SebType to the latest version.",
                "将 SebType 更新到最新版本。",
                "SebType を最新バージョンに更新します。",
            ),
            t.tr(
                "Your settings and learned words stay right where they are.",
                "原有设置和已学词库都会保留。",
                "設定や学習した単語はそのまま引き継がれます。",
            ),
            t.tr("Update", "更新", "アップデート"),
        )
    } else {
        (
            t.tr("Install SebType", "安装 SebType", "SebType をインストール"),
            t.tr(
                "Chinese, Japanese, and English input in one place.",
                "支持中文、日语和英文输入。",
                "中国語・日本語・英語をまとめて入力できます。",
            ),
            t.tr(
                "Installs Chinese (Pinyin and Wubi 86), Japanese, and SebType Configurator.",
                "包含中文（拼音、五笔 86）、日语、英文输入，以及 SebType 设置。",
                "中国語（ピンイン・五筆86）、日本語、英語と、SebType 設定をインストールします。",
            ),
            t.tr("Install", "安装", "インストール"),
        )
    };

    let footer = row()
        .w_full()
        .pt(8.0)
        .items_center()
        .child(spacer())
        .child(pixel_button(
            ButtonOpts {
                key: "setup-install-btn",
                label: button_label,
                primary: true,
                locale: state.locale,
                plain,
                ..ButtonOpts::primary("setup-install-btn", button_label, state.locale)
            },
            |s| s.emit(UiEvent::SetupStartInstall),
        ));

    pixel_frame(plain, th.surface, 22.0, 14.0)
        .key("setup-welcome-card")
        .w_full()
        .h_full()
        .min_h(0.0)
        .items_center()
        .child(spacer())
        .child(bank.mascot_view(72.0))
        .child(
            heading_text(heading, state.locale, 24.0, plain)
                .color(th.key)
                .align(Align::Center)
                .wrap(),
        )
        .child(
            text(lead)
                .font(typo::body())
                .color(th.ink)
                .align(Align::Center)
                .wrap(),
        )
        .child(
            text(detail)
                .font(typo::body())
                .color(th.ink)
                .w_full()
                .pt(6.0)
                .wrap(),
        )
        .child(spacer())
        .child(footer)
}

// --- Step 1: Installing ---

fn installing_step(state: &UiState, t: &Strs, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    let phase = state.setup.install_phase;
    let is_update = state.setup.installed || state.setup.upgrade;

    let heading = if is_update {
        t.tr(
            "Updating SebType",
            "正在更新 SebType",
            "SebType をアップデート中",
        )
    } else {
        t.tr(
            "Installing SebType",
            "正在安装 SebType",
            "SebType をインストール中",
        )
    };

    let status_text = match (is_update, phase) {
        (true, InstallPhase::Packages) => t.tr(
            "Updating packages…",
            "正在更新软件包…",
            "パッケージを更新しています…",
        ),
        (true, InstallPhase::UserSetup) => t.tr(
            "Updating your setup…",
            "正在更新配置…",
            "設定を更新しています…",
        ),
        (true, InstallPhase::Failed) => t.tr(
            "Couldn't finish updating",
            "更新未能完成",
            "アップデートに失敗しました",
        ),
        (false, InstallPhase::Packages) => t.tr(
            "Installing packages…",
            "正在安装软件包…",
            "パッケージをインストールしています…",
        ),
        (false, InstallPhase::UserSetup) => t.tr(
            "Finishing setup…",
            "正在完成配置…",
            "初期設定を行っています…",
        ),
        (false, InstallPhase::Failed) => t.tr(
            "Couldn't finish installing",
            "安装未能完成",
            "インストールに失敗しました",
        ),
    };

    let mut card = pixel_frame(plain, th.surface, 24.0, 14.0)
        .key("setup-installing-card")
        .w_full()
        .grow(1.0)
        .items_center()
        .child(spacer())
        .child(
            heading_text(heading, state.locale, 22.0, plain)
                .color(th.key)
                .align(Align::Center),
        )
        .child(
            text(status_text)
                .font(typo::card_title())
                .color(if phase == InstallPhase::Failed {
                    th.danger
                } else {
                    th.ink
                })
                .align(Align::Center)
                .wrap(),
        );

    if phase != InstallPhase::Failed {
        let detail = match (is_update, phase) {
            (true, InstallPhase::Packages) => t.tr(
                "Approve the administrator prompt when it appears. Your settings and learned words won't be touched.",
                "需要管理员权限，请在弹窗中允许。原有设置和词库都会保留。",
                "管理者パスワードの確認が出たら許可してください。設定や学習した単語はそのまま残ります。",
            ),
            (true, _) => t.tr(
                "Updating input methods and SebType Configurator…",
                "正在更新输入法和 SebType 设置…",
                "入力環境と SebType 設定を更新しています…",
            ),
            (false, InstallPhase::Packages) => t.tr(
                "Approve the administrator prompt when it appears.",
                "需要管理员权限，请在弹窗中允许。",
                "管理者パスワードの確認が出たら許可してください。",
            ),
            (false, _) => t.tr(
                "Setting up your input methods and SebType Configurator…",
                "正在配置输入法和 SebType 设置…",
                "入力環境と SebType 設定を準備しています…",
            ),
        };
        let frac = if phase == InstallPhase::Packages {
            0.45
        } else {
            0.85
        };
        card = card
            .child(
                text(detail)
                    .font(typo::status())
                    .color(th.muted)
                    .align(Align::Center)
                    .wrap(),
            )
            .child(progress_bar_flex(frac, 20.0, plain));
    } else if !state.setup.install_error.is_empty() {
        card = card.child(
            pixel_frame(plain, th.pink, 12.0, 0.0).w_full().child(
                text(&state.setup.install_error)
                    .font(typo::status())
                    .color(th.danger)
                    .wrap(),
            ),
        );
    }

    card = card.child(spacer());

    if phase == InstallPhase::Failed {
        card = card.child(row().w_full().pt(8.0).items_center().child(spacer()).child(
            pixel_button(
                ButtonOpts {
                    key: "setup-retry-btn",
                    label: t.tr("Retry", "重试", "やり直す"),
                    primary: true,
                    locale: state.locale,
                    plain,
                    ..ButtonOpts::primary(
                        "setup-retry-btn",
                        t.tr("Retry", "重试", "やり直す"),
                        state.locale,
                    )
                },
                |s| s.emit(UiEvent::SetupStartInstall),
            ),
        ));
    }
    card.h_full().min_h(0.0)
}

// --- Step 2: Common settings (#444, #471) ---

fn lang_switch_chip(
    key: &'static str,
    name: &'static str,
    on: bool,
    enabled: bool,
    mobile: bool,
    plain: bool,
    on_toggle: impl Fn(&mut UiState) + Clone + 'static,
) -> El {
    let th = ThemeColors::for_plain(plain);
    row()
        .items_center()
        .gap(6.0)
        .child(pixel_switch_touch(
            key, name, on, true, mobile, enabled, plain, on_toggle,
        ))
        .child(text(name).font(typo::body()).color(th.ink))
}

fn common_step(state: &UiState, t: &Strs, plain: bool, narrow: bool, mobile: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    let langs_on = state.setup.langs_on_count();

    let mut body = col().w_full().gap(14.0).child(
        col()
            .w_full()
            .gap(4.0)
            .child(
                heading_text(
                    t.tr("Common settings", "常用设置", "よく使う設定"),
                    state.locale,
                    21.0,
                    plain,
                )
                .color(th.key),
            )
            .child(
                text(t.tr(
                    "You can change any of these later in SebType Configurator.",
                    "之后随时可以在 SebType 设置里调整。",
                    "あとから SebType 設定でいつでも変更できます。",
                ))
                .font(typo::status())
                .color(th.muted)
                .wrap(),
            ),
    );

    if state.setup.show_langs {
        let switches = col()
            .gap(8.0)
            .child(
                row()
                    .items_center()
                    .gap(12.0)
                    .child(
                        lang_switch_chip(
                            "setup-lang-en",
                            "English",
                            state.setup.lang_en,
                            !state.setup.lang_en || langs_on > 1,
                            mobile,
                            plain,
                            |s| s.setup.lang_en = !s.setup.lang_en,
                        )
                        .min_w(168.0),
                    )
                    .child(lang_switch_chip(
                        "setup-lang-zh",
                        "中文（拼音）",
                        state.setup.lang_zh,
                        !state.setup.lang_zh || langs_on > 1,
                        mobile,
                        plain,
                        |s| s.setup.lang_zh = !s.setup.lang_zh,
                    )),
            )
            .child(
                row()
                    .items_center()
                    .gap(12.0)
                    .child(
                        lang_switch_chip(
                            "setup-lang-wb",
                            "中文（五笔）",
                            state.setup.lang_wb,
                            !state.setup.lang_wb || langs_on > 1,
                            mobile,
                            plain,
                            |s| s.setup.lang_wb = !s.setup.lang_wb,
                        )
                        .min_w(168.0),
                    )
                    .child(lang_switch_chip(
                        "setup-lang-ja",
                        "日本語",
                        state.setup.lang_ja,
                        !state.setup.lang_ja || langs_on > 1,
                        mobile,
                        plain,
                        |s| s.setup.lang_ja = !s.setup.lang_ja,
                    )),
            );
        body = body.child(if narrow {
            col()
                .w_full()
                .gap(8.0)
                .child(
                    text(t.tr("Languages", "语言", "言語"))
                        .font(typo::body())
                        .color(th.ink),
                )
                .child(switches)
        } else {
            settings_row(
                t.tr("Languages", "语言", "言語"),
                None,
                true,
                plain,
                switches,
            )
        });
    }

    body = body
        .child(settings_row(
            "中文",
            None,
            true,
            plain,
            segmented_row(
                "setup-zh-script",
                &[("简体", false), ("繁體", true)],
                state.setup.traditional,
                true,
                mobile,
                state.locale,
                plain,
                true,
                |s, trad| s.setup.traditional = trad,
            ),
        ))
        .child(settings_row(
            t.tr("Theme", "主题", "テーマ"),
            None,
            true,
            plain,
            segmented_row(
                "setup-theme",
                &[
                    ("Picnic", true),
                    (
                        t.tr("System style", "系统样式", "システムのスタイル"),
                        false,
                    ),
                ],
                state.setup.picnic,
                true,
                mobile,
                state.locale,
                plain,
                false,
                |s, picnic| s.setup.picnic = picnic,
            ),
        ))
        .child(settings_row(
            t.tr("Layout", "排列", "並び"),
            None,
            true,
            plain,
            segmented_row(
                "setup-layout",
                &[
                    (t.tr("Horizontal", "横排", "横"), false),
                    (t.tr("Vertical", "竖排", "縦"), true),
                ],
                state.setup.vertical,
                true,
                mobile,
                state.locale,
                plain,
                false,
                |s, vert| s.setup.vertical = vert,
            ),
        ))
        .child(settings_row(
            t.tr("Candidates per page", "每页候选词", "1 ページの候補数"),
            None,
            true,
            plain,
            segmented_row(
                "setup-page-size",
                &[("5", 5), ("6", 6), ("7", 7), ("8", 8), ("9", 9)],
                state.setup.page_size,
                true,
                mobile,
                state.locale,
                plain,
                true,
                |s, sz| s.setup.page_size = sz,
            ),
        ));

    if !state.setup.common_error.is_empty() {
        body = body.child(
            text(&state.setup.common_error)
                .font(typo::status_bold())
                .color(th.danger)
                .wrap(),
        );
    }

    let footer = row()
        .w_full()
        .pt(8.0)
        .items_center()
        .child(spacer())
        .child(pixel_button(
            ButtonOpts {
                key: "setup-common-next",
                label: t.tr("Next", "下一步", "次へ"),
                primary: true,
                enabled: !state.setup.common_busy,
                locale: state.locale,
                plain,
                ..ButtonOpts::primary(
                    "setup-common-next",
                    t.tr("Next", "下一步", "次へ"),
                    state.locale,
                )
            },
            |s| s.emit(UiEvent::SetupSaveCommon),
        ));

    pixel_frame(plain, th.surface, 20.0, 12.0)
        .key("setup-common-card")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .key("setup-common-scroll")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        )
        .child(footer)
}

// --- Step 3: Account Sync ---

fn submit_setup_sync(s: &mut UiState) {
    if s.setup.sync_busy {
        return;
    }
    let server = s.setup.edit_sync_server.text.clone();
    let user = s.setup.edit_sync_user.text.clone();
    let password = s.setup.sync_password_string();
    if !can_submit_sync(&server, &user, &password) {
        return;
    }
    s.emit(UiEvent::SetupSaveSync {
        server,
        user,
        password,
    });
}

fn sync_step(state: &UiState, t: &Strs, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    let busy = state.setup.sync_busy;
    let server_txt = &state.setup.edit_sync_server.text;
    let user_txt = &state.setup.edit_sync_user.text;
    let pw_txt = state.setup.sync_password_string();
    let can_submit = !busy && can_submit_sync(server_txt, user_txt, &pw_txt);
    let submit_label = if state.setup.sync_check.failed() {
        t.tr(
            "Save anyway & continue",
            "仍然保存并继续",
            "このまま保存して続行",
        )
    } else {
        t.tr("Sign in & continue", "登录并继续", "サインインして続行")
    };

    let mut card = pixel_frame(plain, th.surface, 18.0, 12.0)
        .key("setup-sync-card")
        .w_full()
        .grow(1.0)
        .child(
            heading_text(
                t.tr("Account sync", "账号同步", "アカウント同期"),
                state.locale,
                21.0,
                plain,
            )
            .color(th.key),
        )
        .child(
            text(t.tr(
                "Use your own sync server to keep learned words and custom dictionaries in sync across devices. You can also set this up later.",
                "连接你的同步服务器，在多台设备间同步词库和常用词。也可以先跳过，以后在 SebType 设置里再配。",
                "自分の同期サーバーをつなぐと、学習した単語や辞書をほかの端末と同期できます。あとから SebType 設定で設定することもできます。",
            ))
            .font(typo::status())
            .color(th.muted)
            .wrap(),
        )
        .child(text_field(
            "setup-sync-server",
            t.tr("Server address", "服务器地址", "サーバーのアドレス"),
            "sync.example.com",
            !busy,
            plain,
            &state.setup.edit_sync_server,
            |s| &mut s.setup.edit_sync_server,
        ));

    if !server_txt.is_empty() && !server_input_valid(server_txt) {
        card = card.child(
            text(t.tr(
                "An https:// address",
                "需要 https:// 地址",
                "https:// のアドレスを入力してください",
            ))
            .font(typo::status_bold())
            .color(th.danger),
        );
    }

    card = card
        .child(text_field(
            "setup-sync-user",
            t.tr("Username", "用户名", "ユーザー名"),
            "",
            !busy,
            plain,
            &state.setup.edit_sync_user,
            |s| &mut s.setup.edit_sync_user,
        ))
        .child(secret_field_submit(
            "setup-sync-password",
            t.tr("Password", "密码", "パスワード"),
            "",
            t.tr("Show password", "显示密码", "パスワードを表示"),
            t.tr("Hide password", "隐藏密码", "パスワードを隠す"),
            !busy,
            plain,
            false,
            &state.setup.edit_sync_password,
            |s| &mut s.setup.edit_sync_password,
            |s, _| submit_setup_sync(s),
            UiState::toggle_setup_password_visibility,
        ));

    if state.setup.sync_check != SyncCheck::None {
        let mut status_row = row().w_full().items_center().gap(8.0);
        if state.setup.sync_check == SyncCheck::Connected || state.setup.sync_check.failed() {
            status_row = status_row.child(status_mark(
                state.setup.sync_check == SyncCheck::Connected,
                plain,
            ));
        }
        status_row = status_row.child(
            text(t.sync_check_text(state.setup.sync_check))
                .font(typo::status())
                .color(if state.setup.sync_check.failed() {
                    th.danger
                } else {
                    th.muted
                })
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        );
        card = card.child(status_row);
    }

    if !state.setup.sync_error.is_empty() {
        card = card.child(
            text(&state.setup.sync_error)
                .font(typo::status_bold())
                .color(th.danger)
                .wrap(),
        );
    }

    let footer = row()
        .w_full()
        .pt(8.0)
        .items_center()
        .child(pixel_button(
            ButtonOpts {
                key: "setup-sync-skip",
                label: t.tr("Skip", "跳过", "スキップ"),
                enabled: !busy,
                locale: state.locale,
                plain,
                ..ButtonOpts::secondary(
                    "setup-sync-skip",
                    t.tr("Skip", "跳过", "スキップ"),
                    state.locale,
                )
            },
            |s| {
                s.setup.edit_sync_password = SecretInput::new("");
                s.emit(UiEvent::SetupSkipSync);
            },
        ))
        .child(spacer())
        .child(pixel_button(
            ButtonOpts {
                key: "setup-sync-submit",
                label: submit_label,
                primary: true,
                enabled: can_submit,
                locale: state.locale,
                plain,
                ..ButtonOpts::primary("setup-sync-submit", submit_label, state.locale)
            },
            submit_setup_sync,
        ));

    card.h_full().min_h(0.0).child(spacer()).child(footer)
}

// --- Step 4: Ready / Tips (#445) ---

fn check_row(
    index: usize,
    check: &ReadyCheck,
    busy: bool,
    locale: Locale,
    plain: bool,
    t: &Strs,
) -> El {
    let th = ThemeColors::for_plain(plain);
    let mut r = row()
        .key(format!("setup-check-{index}"))
        .w_full()
        .items_center()
        .gap(10.0)
        .py(4.0)
        .child(status_mark(check.ok, plain))
        .child(
            text(t.ready_check_text(check))
                .font(typo::body())
                .color(th.ink)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        );

    if !check.ok {
        let fix_key = format!("setup-check-fix-{index}");
        let label = t.ready_fix_label(check, busy);
        r = r.child(pixel_button(
            ButtonOpts {
                key: &fix_key,
                label,
                primary: true,
                compact: true,
                enabled: !busy,
                locale,
                plain,
                ..ButtonOpts::primary(&fix_key, label, locale)
            },
            move |s| s.emit(UiEvent::SetupFix(index)),
        ));
    }
    r
}

fn tip_row(key_str: &str, desc: &str, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    row()
        .w_full()
        .items_center()
        .gap(12.0)
        .py(3.0)
        .child(el().min_w(112.0).child(kbd_cap(key_str, plain)))
        .child(
            text(desc)
                .font(typo::body())
                .color(th.ink)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        )
}

fn ready_step(state: &UiState, t: &Strs, plain: bool, mobile: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    let title = if state.setup.ready {
        t.tr(
            "SebType is ready!",
            "SebType 已准备就绪！",
            "SebType の準備ができました！",
        )
    } else if state.setup.ready_checks.is_empty() {
        t.tr("Checking…", "正在检查…", "確認しています…")
    } else {
        t.tr("Almost ready", "即将就绪", "あと少しです")
    };

    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(heading_text(title, state.locale, 22.0, plain).color(th.key));

    if !state.setup.ready && !state.setup.ready_checks.is_empty() {
        body = body.child(
            text(t.tr(
                "A few quick steps left so SebType works everywhere:",
                "还有几步，完成后就能在所有应用里使用 SebType：",
                "すべてのアプリで使うには、あと次の手順が必要です：",
            ))
            .font(typo::status())
            .color(th.muted)
            .wrap(),
        );
    }

    for (i, check) in state.setup.ready_checks.iter().enumerate() {
        body = body.child(check_row(
            i,
            check,
            state.setup.fixing == Some(i),
            state.locale,
            plain,
            t,
        ));
    }

    if !state.setup.ready_error.is_empty() {
        body = body.child(
            text(&state.setup.ready_error)
                .font(typo::status_bold())
                .color(th.danger)
                .wrap(),
        );
    }

    if state.setup.ready {
        body = body
            .child(
                tip_row(
                    "Win+Space",
                    t.tr(
                        "Switch EN → 中 → あ",
                        "切换 EN → 中 → あ",
                        "EN → 中 → あ を切り替え",
                    ),
                    plain,
                )
                .pt(6.0),
            )
            .child(tip_row(
                "Shift",
                t.tr(
                    "Tap Shift in Chinese or Japanese for quick English",
                    "中文或日语输入时轻按 Shift 临时打英文",
                    "中国語・日本語の入力中に短く押すと英字入力",
                ),
                plain,
            ))
            .child(tip_row(
                "Ctrl+Shift+F",
                t.tr("Switch 简 ↔ 繁", "切换简 ↔ 繁", "簡体字 ↔ 繁体字を切り替え"),
                plain,
            ))
            .child(tip_row(
                "Alt+`",
                t.tr(
                    "Switch あ ↔ ア",
                    "切换 あ ↔ ア",
                    "ひらがな ↔ カタカナを切り替え",
                ),
                plain,
            ));
    }

    let footer = row()
        .w_full()
        .pt(8.0)
        .items_center()
        .gap(10.0)
        .child(
            row()
                .items_center()
                .gap(10.0)
                .child(pixel_switch_touch(
                    "setup-open-configurator-switch",
                    t.tr(
                        "Open SebType Configurator",
                        "打开 SebType 设置",
                        "SebType 設定を開く",
                    ),
                    state.setup.open_configurator,
                    false,
                    mobile,
                    true,
                    plain,
                    |s| s.setup.open_configurator = !s.setup.open_configurator,
                ))
                .child(
                    text(t.tr(
                        "Open SebType Configurator",
                        "打开 SebType 设置",
                        "SebType 設定を開く",
                    ))
                    .font(typo::body())
                    .color(th.ink),
                ),
        )
        .child(spacer())
        .child(pixel_button(
            ButtonOpts {
                key: "setup-finish-btn",
                label: t.tr("Finish", "完成", "完了"),
                primary: true,
                locale: state.locale,
                plain,
                ..ButtonOpts::primary(
                    "setup-finish-btn",
                    t.tr("Finish", "完成", "完了"),
                    state.locale,
                )
            },
            |s| s.emit(UiEvent::SetupFinish),
        ));

    pixel_frame(plain, th.surface, 20.0, 12.0)
        .key("setup-ready-card")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .key("setup-ready-scroll")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        )
        .child(footer)
}

// --- Android Mobile 5-Step Setup Wizard (`Setup.kt` parity) ---

fn android_setup_step_num(state: &UiState) -> u8 {
    if !state.setup.android_enabled {
        1
    } else if !state.setup.android_chosen {
        2
    } else if !state.setup.android_common_passed {
        3
    } else if !state.setup.android_sync_passed {
        4
    } else {
        5
    }
}

fn mobile_setup_view(state: &UiState, ctx: &ViewCtx, t: &Strs) -> El {
    let bank = icons();
    let step = android_setup_step_num(state);
    let step_label = t.fmt2(
        "Setup · step {} of {}",
        "设置向导 · 第 {} 步，共 {} 步",
        "セットアップ · ステップ {} / {}",
        &step.to_string(),
        "5",
    );
    let progress = f32::from(step) / 5.0;

    let lead_text = match step {
        1 => t.tr(
            "Welcome to SebType! First, turn it on in Android's keyboard settings.",
            "欢迎使用 SebType！先去系统设置里开启 SebType。",
            "SebType へようこそ！まず Android の設定で SebType をオンにしてください。",
        ),
        2 => t.tr(
            "Next, switch your keyboard to SebType.",
            "接下来，把当前输入法切换为 SebType。",
            "次に、使うキーボードを SebType に切り替えてください。",
        ),
        3 => t.tr(
            "Pick your defaults. Everything here can be changed later in Settings.",
            "选一下常用偏好，之后随时可以在设置里调整。",
            "基本の設定を選びましょう。あとから設定でいつでも変えられます。",
        ),
        4 => t.tr(
            "Connect your own sync server to share learned words and dictionaries across devices, or skip for now.",
            "连接你的同步服务器，在多台设备间同步词库和常用词；也可以先跳过。",
            "自分の同期サーバーをつなぐと、学習した単語や辞書をほかの端末と同期できます。あとで設定することもできます。",
        ),
        _ => t.tr(
            "You're all set! A few handy gestures to know:",
            "一切就绪！这几个手势很好用：",
            "準備完了です！知っておくと便利な操作：",
        ),
    };

    let mascot_size = if step <= 2 { 112.0 } else { 72.0 };
    let mut scroll_col = col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .items_center()
        .child(bank.mascot_view(mascot_size))
        .child(
            col()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(tag_pill(&step_label, palette::PINK, palette::ACCENT, false))
                .child(progress_bar_flex(progress, 12.0, false))
                .child(
                    text(lead_text)
                        .font(typo::body())
                        .color(palette::INK)
                        .align(Align::Center)
                        .wrap(),
                ),
        );

    if step == 3 {
        // Globe order
        let langs_on = state.langs_on_count();
        let len = state.langs.len();
        let mut langs_card = pixel_frame(false, palette::SURFACE, 14.0, metrics::SETTINGS_ROW_GAP)
            .key("mobile-setup-langs-card")
            .w_full();
        for (i, item) in state.langs.iter().enumerate() {
            let name = Strs::lang_name(&item.id);
            let can_toggle = !(item.on && langs_on <= 1);
            let up_key = format!("setup-lang-up-{}", item.id);
            let down_key = format!("setup-lang-down-{}", item.id);
            let sw_key = format!("setup-lang-sw-{}", item.id);
            let row_el = row()
                .w_full()
                .min_h(metrics::MOBILE_TOUCH_MIN)
                .items_center()
                .gap(8.0)
                .child(pixel_button(
                    ButtonOpts {
                        key: &up_key,
                        label: "",
                        icon: Some(&bank.up),
                        icon_scale: 2.0,
                        compact: true,
                        mobile: true,
                        enabled: i > 0,
                        locale: state.locale,
                        ..ButtonOpts::secondary(&up_key, "", state.locale)
                    },
                    move |s| {
                        if i > 0 && i < s.langs.len() {
                            s.langs.swap(i, i - 1);
                            s.emit(UiEvent::MoveLang { from: i, to: i - 1 });
                        }
                    },
                ))
                .child(pixel_button(
                    ButtonOpts {
                        key: &down_key,
                        label: "",
                        icon: Some(&bank.down),
                        icon_scale: 2.0,
                        compact: true,
                        mobile: true,
                        enabled: i + 1 < len,
                        locale: state.locale,
                        ..ButtonOpts::secondary(&down_key, "", state.locale)
                    },
                    move |s| {
                        if i + 1 < s.langs.len() {
                            s.langs.swap(i, i + 1);
                            s.emit(UiEvent::MoveLang { from: i, to: i + 1 });
                        }
                    },
                ))
                .child(
                    text(name)
                        .font(typo::body())
                        .color(palette::INK)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(pixel_switch_touch(
                    &sw_key,
                    name,
                    item.on,
                    false,
                    true,
                    can_toggle,
                    false,
                    move |s| {
                        if let Some(entry) = s.langs.get_mut(i) {
                            let next = !entry.on;
                            entry.on = next;
                            s.emit(UiEvent::SetLang { index: i, on: next });
                        }
                    },
                ));
            langs_card = langs_card.child(row_el);
        }

        let ready = state.settings_ready;
        let layouts_card = pixel_frame(false, palette::SURFACE, 14.0, metrics::SETTINGS_ROW_GAP)
            .key("mobile-setup-layouts-card")
            .w_full()
            .child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(
                        text(t.tr("English layout", "英文布局", "英語レイアウト"))
                            .font(typo::body())
                            .color(palette::INK),
                    )
                    .child(segmented_row(
                        "setup-en-layout",
                        &[
                            (t.tr("26-key", "26 键", "26 キー"), false),
                            (t.tr("9-key", "9 键", "9 キー"), true),
                        ],
                        state.android.en_layout_9key,
                        ready,
                        true,
                        state.locale,
                        false,
                        true,
                        |s, is_9key| {
                            if s.settings_ready && s.android.en_layout_9key != is_9key {
                                s.android.en_layout_9key = is_9key;
                                s.emit(UiEvent::SetAndroidPref {
                                    key: AndroidPrefKey::EnLayout9key,
                                    value: AndroidPrefValue::Bool(is_9key),
                                });
                            }
                        },
                    )),
            )
            .child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(
                        text(t.tr(
                            "Pinyin keyboard layout",
                            "拼音键盘布局",
                            "ピンインキーボード配列",
                        ))
                        .font(typo::body())
                        .color(palette::INK),
                    )
                    .child(segmented_row(
                        "setup-zh-layout",
                        &[
                            (t.tr("26-key", "26 键", "26 キー"), false),
                            (t.tr("9-key（九宫格）", "九宫格", "9 キー（九宮格）"), true),
                        ],
                        state.android.zh_layout_9key,
                        ready,
                        true,
                        state.locale,
                        false,
                        true,
                        |s, is_9key| {
                            if s.settings_ready && s.android.zh_layout_9key != is_9key {
                                s.android.zh_layout_9key = is_9key;
                                s.emit(UiEvent::SetAndroidPref {
                                    key: AndroidPrefKey::ZhLayout9key,
                                    value: AndroidPrefValue::Bool(is_9key),
                                });
                            }
                        },
                    )),
            );

        let common_switches = pixel_frame(false, palette::SURFACE, 14.0, metrics::SETTINGS_ROW_GAP)
            .key("mobile-setup-switches-card")
            .w_full()
            .child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(
                        col()
                            .gap(2.0)
                            .child(
                                text(t.tr("Default characters", "默认字形", "既定の字体"))
                                    .font(typo::body())
                                    .color(palette::INK),
                            )
                            .child(
                                text(t.tr(
                                    "Switch anytime from the keyboard toolbar",
                                    "随时可从键盘工具栏切换",
                                    "キーボードのツールバーからいつでも切り替え",
                                ))
                                .font(typo::status())
                                .color(palette::MUTED)
                                .wrap(),
                            ),
                    )
                    .child(segmented_row(
                        "setup-zh-script",
                        &[("简体", false), ("繁體", true)],
                        state.zh_traditional,
                        ready,
                        true,
                        state.locale,
                        false,
                        true,
                        |s, trad| {
                            if s.settings_ready && s.zh_traditional != trad {
                                s.zh_traditional = trad;
                                s.emit(UiEvent::ZhChanged);
                            }
                        },
                    )),
            )
            .child(settings_row(
                t.tr("Quick switch", "快速切换", "クイック切替"),
                Some(t.tr(
                    "A globe tap switches between English and the last other language; hold it for the list",
                    "点按地球键在英文和上次使用的其他语言间切换；长按显示列表",
                    "地球儀キーをタップで英語と前回使った言語を切り替え、長押しで一覧を表示",
                )),
                ready,
                false,
                pixel_switch_touch(
                    "setup-quick-sw",
                    t.tr("Quick switch", "快速切换", "クイック切替"),
                    state.android.quick_switch,
                    false,
                    true,
                    ready,
                    false,
                    |s| {
                        if s.settings_ready {
                            s.android.quick_switch = !s.android.quick_switch;
                            s.emit(UiEvent::SetAndroidPref {
                                key: AndroidPrefKey::QuickSwitch,
                                value: AndroidPrefValue::Bool(s.android.quick_switch),
                            });
                        }
                    },
                ),
            ))
            .child(settings_row(
                t.tr("Show number row", "显示数字行", "数字行を表示"),
                Some(t.tr(
                    "A row of numbers above the letters",
                    "在字母上方显示一行数字",
                    "文字キーの上に数字の行を表示",
                )),
                ready,
                false,
                pixel_switch_touch(
                    "setup-numrow-sw",
                    t.tr("Show number row", "显示数字行", "数字行を表示"),
                    state.android.number_row,
                    false,
                    true,
                    ready,
                    false,
                    |s| {
                        if s.settings_ready {
                            s.android.number_row = !s.android.number_row;
                            s.emit(UiEvent::SetAndroidPref {
                                key: AndroidPrefKey::NumberRow,
                                value: AndroidPrefValue::Bool(s.android.number_row),
                            });
                        }
                    },
                ),
            ))
            .child(settings_row(
                t.tr("Vibrate on keypress", "按键振动", "キー押下時にバイブレーション"),
                None,
                ready,
                false,
                pixel_switch_touch(
                    "setup-vibrate-sw",
                    t.tr("Vibrate on keypress", "按键振动", "キー押下時にバイブレーション"),
                    state.android.vibrate,
                    false,
                    true,
                    ready,
                    false,
                    |s| {
                        if s.settings_ready {
                            s.android.vibrate = !s.android.vibrate;
                            s.emit(UiEvent::SetAndroidPref {
                                key: AndroidPrefKey::Vibrate,
                                value: AndroidPrefValue::Bool(s.android.vibrate),
                            });
                        }
                    },
                ),
            ))
            .child(settings_row(
                t.tr("Sound on keypress", "按键音", "キー押下時に音を鳴らす"),
                None,
                ready,
                false,
                pixel_switch_touch(
                    "setup-sound-sw",
                    t.tr("Sound on keypress", "按键音", "キー押下時に音を鳴らす"),
                    state.android.sound,
                    false,
                    true,
                    ready,
                    false,
                    |s| {
                        if s.settings_ready {
                            s.android.sound = !s.android.sound;
                            s.emit(UiEvent::SetAndroidPref {
                                key: AndroidPrefKey::Sound,
                                value: AndroidPrefValue::Bool(s.android.sound),
                            });
                        }
                    },
                ),
            ));

        scroll_col = scroll_col
            .child(langs_card)
            .child(layouts_card)
            .child(common_switches)
            .child(el().h(12.0));
    } else if step == 4 {
        if !state.sync_user.is_empty() {
            let summary = format!("{} · {}", state.sync_user, state.sync_server);
            scroll_col = scroll_col.child(
                pixel_frame(false, palette::SURFACE, 14.0, 6.0)
                    .key("mobile-setup-sync-signed-in")
                    .w_full()
                    .child(
                        text(t.tr("Sync account", "同步账号", "同期アカウント"))
                            .font(typo::card_title())
                            .color(palette::INK),
                    )
                    .child(text(summary).font(typo::status()).color(palette::MUTED)),
            );
        } else {
            let busy = state.setup.sync_busy;
            let server_txt = &state.setup.edit_sync_server.text;
            let mut sync_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
                .key("mobile-setup-sync-card")
                .w_full()
                .child(text_field(
                    "setup-sync-server",
                    t.tr("Server address", "服务器地址", "サーバーのアドレス"),
                    "sync.example.com",
                    !busy,
                    false,
                    &state.setup.edit_sync_server,
                    |s| &mut s.setup.edit_sync_server,
                ));
            if !server_txt.is_empty() && !server_input_valid(server_txt) {
                sync_card = sync_card.child(
                    text(t.tr(
                        "An https:// address",
                        "需要 https:// 地址",
                        "https:// のアドレスを入力してください",
                    ))
                    .font(typo::status_bold())
                    .color(palette::ERROR),
                );
            }
            sync_card = sync_card
                .child(text_field(
                    "setup-sync-user",
                    t.tr("Username", "用户名", "ユーザー名"),
                    "",
                    !busy,
                    false,
                    &state.setup.edit_sync_user,
                    |s| &mut s.setup.edit_sync_user,
                ))
                .child(secret_field_submit(
                    "setup-sync-password",
                    t.tr("Password", "密码", "パスワード"),
                    "",
                    t.tr("Show password", "显示密码", "パスワードを表示"),
                    t.tr("Hide password", "隐藏密码", "パスワードを隠す"),
                    !busy,
                    false,
                    true,
                    &state.setup.edit_sync_password,
                    |s| &mut s.setup.edit_sync_password,
                    |s, _| submit_setup_sync(s),
                    UiState::toggle_setup_password_visibility,
                ));
            if state.setup.sync_check != SyncCheck::None {
                let mut status_row = row().w_full().items_center().gap(8.0);
                if state.setup.sync_check == SyncCheck::Connected || state.setup.sync_check.failed()
                {
                    status_row = status_row.child(status_mark(
                        state.setup.sync_check == SyncCheck::Connected,
                        false,
                    ));
                }
                status_row = status_row.child(
                    text(t.sync_check_text(state.setup.sync_check))
                        .font(typo::status())
                        .color(if state.setup.sync_check.failed() {
                            palette::ERROR
                        } else {
                            palette::MUTED
                        })
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                );
                sync_card = sync_card.child(status_row);
            }
            scroll_col = scroll_col.child(sync_card);
        }
    } else if step == 5 {
        scroll_col = scroll_col.child(mobile_tips_card(state.android.quick_switch, t));
    }

    // Bottom pinned action buttons
    let mut actions = col().w_full().gap(8.0).pt(8.0);
    match step {
        1 => {
            actions = actions.child(pixel_button(
                ButtonOpts {
                    key: "mobile-setup-enable",
                    label: t.tr("Turn on SebType", "启用 SebType", "SebType をオンにする"),
                    primary: true,
                    mobile: true,
                    locale: state.locale,
                    ..ButtonOpts::primary(
                        "mobile-setup-enable",
                        t.tr("Turn on SebType", "启用 SebType", "SebType をオンにする"),
                        state.locale,
                    )
                },
                |s| s.emit(UiEvent::SetupEnableKeyboard),
            ));
        }
        2 => {
            actions = actions.child(pixel_button(
                ButtonOpts {
                    key: "mobile-setup-choose",
                    label: t.tr("Choose SebType", "选择 SebType", "SebType を選択"),
                    primary: true,
                    mobile: true,
                    locale: state.locale,
                    ..ButtonOpts::primary(
                        "mobile-setup-choose",
                        t.tr("Choose SebType", "选择 SebType", "SebType を選択"),
                        state.locale,
                    )
                },
                |s| s.emit(UiEvent::SetupChooseKeyboard),
            ));
        }
        3 => {
            actions = actions.child(pixel_button(
                ButtonOpts {
                    key: "mobile-setup-continue",
                    label: t.tr("Continue", "继续", "次へ"),
                    primary: true,
                    mobile: true,
                    locale: state.locale,
                    ..ButtonOpts::primary(
                        "mobile-setup-continue",
                        t.tr("Continue", "继续", "次へ"),
                        state.locale,
                    )
                },
                |s| s.setup.android_common_passed = true,
            ));
        }
        4 => {
            if !state.sync_user.is_empty() {
                actions = actions.child(pixel_button(
                    ButtonOpts {
                        key: "mobile-setup-sync-continue",
                        label: t.tr("Continue", "继续", "次へ"),
                        primary: true,
                        mobile: true,
                        locale: state.locale,
                        ..ButtonOpts::primary(
                            "mobile-setup-sync-continue",
                            t.tr("Continue", "继续", "次へ"),
                            state.locale,
                        )
                    },
                    |s| s.setup.android_sync_passed = true,
                ));
            } else {
                let busy = state.setup.sync_busy;
                let can_submit = !busy
                    && can_submit_sync(
                        &state.setup.edit_sync_server.text,
                        &state.setup.edit_sync_user.text,
                        &state.setup.sync_password_string(),
                    );
                let submit_label = if state.setup.sync_check.failed() {
                    t.tr(
                        "Save anyway & continue",
                        "仍然保存并继续",
                        "このまま保存して続行",
                    )
                } else {
                    t.tr("Sign in & continue", "登录并继续", "サインインして続行")
                };
                actions = actions
                    .child(pixel_button(
                        ButtonOpts {
                            key: "setup-sync-submit",
                            label: submit_label,
                            primary: true,
                            mobile: true,
                            enabled: can_submit,
                            locale: state.locale,
                            ..ButtonOpts::primary("setup-sync-submit", submit_label, state.locale)
                        },
                        submit_setup_sync,
                    ))
                    .child(pixel_button(
                        ButtonOpts {
                            key: "setup-sync-skip",
                            label: t.tr("Not now", "暂不设置", "あとで"),
                            mobile: true,
                            enabled: !busy,
                            locale: state.locale,
                            ..ButtonOpts::secondary(
                                "setup-sync-skip",
                                t.tr("Not now", "暂不设置", "あとで"),
                                state.locale,
                            )
                        },
                        |s| {
                            s.setup.edit_sync_password = SecretInput::new("");
                            s.setup.android_sync_passed = true;
                            s.emit(UiEvent::SetupSkipSync);
                        },
                    ));
            }
        }
        _ => {
            actions = actions.child(pixel_button(
                ButtonOpts {
                    key: "mobile-setup-done",
                    label: t.tr("Done", "完成", "完了"),
                    primary: true,
                    mobile: true,
                    locale: state.locale,
                    ..ButtonOpts::primary(
                        "mobile-setup-done",
                        t.tr("Done", "完成", "完了"),
                        state.locale,
                    )
                },
                |s| s.emit(UiEvent::SetupFinish),
            ));
        }
    }

    // Give the pinned bottom action footer a clean solid Picnic cream dock separated by a crisp
    // pixel hairline so scrolling cards tuck smoothly behind the footer without a floating slice.
    let footer_dock = col()
        .w_full()
        .fill(palette::SURFACE)
        .child(el().w_full().h(2.0).fill(palette::OUTLINE))
        .child(
            col()
                .w_full()
                .pt(8.0)
                .pb(ctx.bottom_pad(14.0))
                .pl(ctx.left_pad(16.0))
                .pr(ctx.right_pad(16.0))
                .gap(6.0)
                .child(actions),
        );

    let outer = col()
        .key(format!("mobile-setup-step-{step}"))
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(
                    col()
                        .w_full()
                        .pt(ctx.top_pad(16.0))
                        .pb(16.0)
                        .pl(ctx.left_pad(16.0))
                        .pr(ctx.right_pad(16.0))
                        .child(scroll_col),
                ),
        )
        .child(footer_dock);

    cloth_surface(false, outer)
}
