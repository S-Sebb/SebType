//! 5-step SebType Setup Wizard (`Welcome` -> `Installing` -> `Common settings` -> `Account sync`
//! -> `Ready / Tips`) supporting both Picnic (`plain = false`) and System-style preview
//! (`plain = true` when the user chooses System style on Common settings, #471).

use rune::{Align, Anim, El, ScrollSpec, SecretInput, col, el, row, spacer, text};

use crate::art::icons;
use crate::i18n::{Locale, Strs};
use crate::model::{
    InstallPhase, ReadyCheck, SetupStep, SyncCheck, UiEvent, UiState, can_submit_sync,
    server_input_valid,
};
use crate::screens::ViewCtx;
use crate::theme::{ThemeColors, motion, typo};
use crate::widgets::{
    ButtonOpts, card_divider, cloth_surface, heading_text, kbd_cap, pixel_button, pixel_frame,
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

    let footer = row()
        .w_full()
        .pt(4.0)
        .items_center()
        .child(spacer())
        .child(pixel_button(
            ButtonOpts {
                key: "setup-install-btn",
                label: t.tr("Install", "安装", "インストール"),
                primary: true,
                locale: state.locale,
                plain,
                ..ButtonOpts::primary(
                    "setup-install-btn",
                    t.tr("Install", "安装", "インストール"),
                    state.locale,
                )
            },
            |s| s.emit(UiEvent::SetupStartInstall),
        ));

    pixel_frame(plain, th.surface, 22.0, 12.0)
        .key("setup-welcome-card")
        .w_full()
        .h_full()
        .min_h(0.0)
        .items_center()
        .child(spacer())
        .child(bank.mascot_view(72.0))
        .child(
            heading_text(
                t.tr(
                    "Hi! Let's set up SebType",
                    "你好！来装 SebType 吧",
                    "こんにちは！SebType をはじめよう",
                ),
                state.locale,
                24.0,
                plain,
            )
            .color(th.key)
            .align(Align::Center)
            .wrap(),
        )
        .child(
            text(t.tr(
                "SebType types Chinese, Japanese and English on this PC, just like on your phone.",
                "SebType 让这台电脑像你的手机一样输入中文、日本語和英文。",
                "SebType で、この PC でもスマホと同じように中国語・日本語・英語を入力できます。",
            ))
            .font(typo::body())
            .color(th.ink)
            .align(Align::Center)
            .wrap(),
        )
        .child(card_divider(plain))
        .child(
            text(t.tr(
                "This installs Chinese (Pinyin and Wubi 86), Japanese, and the SebType Configurator.",
                "它会装好中文（拼音与五笔86）、日本語和 SebType 设置。",
                "中国語（ピンイン・五筆86）、日本語、SebType 設定をインストールします。",
            ))
            .font(typo::body())
            .color(th.ink)
            .w_full()
            .wrap(),
        )
        .child(
            text(t.tr(
                "Already have SebType? This updates it and keeps every word it has learned.",
                "已经装过 SebType？这次会更新它，并保留它学会的每一个词。",
                "SebType をもうお使いですか？アップデートしても、覚えた言葉はそのまま残ります。",
            ))
            .font(typo::status())
            .color(th.muted)
            .w_full()
            .wrap(),
        )
        .child(spacer())
        .child(card_divider(plain))
        .child(footer)
}

// --- Step 1: Installing ---

fn installing_step(state: &UiState, t: &Strs, plain: bool) -> El {
    let th = ThemeColors::for_plain(plain);
    let phase = state.setup.install_phase;

    let status_text = match phase {
        InstallPhase::Packages => t.tr(
            "Installing SebType packages…",
            "正在安装 SebType 软件包…",
            "SebType パッケージをインストールしています…",
        ),
        InstallPhase::UserSetup => t.tr(
            "Setting up your account…",
            "正在配置你的账户…",
            "アカウントを設定しています…",
        ),
        InstallPhase::Failed => t.tr(
            "Installation didn't finish",
            "安装未能完成",
            "インストールが完了しませんでした",
        ),
    };

    let mut card = pixel_frame(plain, th.surface, 24.0, 14.0)
        .key("setup-installing-card")
        .w_full()
        .grow(1.0)
        .items_center()
        .child(spacer())
        .child(
            heading_text(
                t.tr(
                    "Setting up SebType",
                    "正在安装 SebType",
                    "SebType をセットアップしています",
                ),
                state.locale,
                22.0,
                plain,
            )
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
        let detail = if phase == InstallPhase::Packages {
            t.tr(
                "Approve the administrator prompt when asked. The words SebType has learned stay.",
                "请在提示时批准管理员授权。SebType 学会的词都会保留。",
                "管理者認証が表示されたら許可してください。SebType が覚えた言葉はそのまま残ります。",
            )
        } else {
            t.tr(
                "Configuring SebType, Chinese, Japanese, and SebType Configurator…",
                "正在配置 SebType、中文、日本語和 SebType 设置…",
                "SebType、中国語、日本語、SebType 設定を構成しています…",
            )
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
        card = card.child(card_divider(plain)).child(
            row()
                .w_full()
                .pt(4.0)
                .items_center()
                .child(spacer())
                .child(pixel_button(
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
                )),
        );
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

    let mut body = col().w_full().gap(10.0).child(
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
                    "You can change all of these later in SebType Configurator.",
                    "这些都可以稍后在 SebType 设置里更改。",
                    "どれもあとから SebType 設定で変更できます。",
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
        body = body
            .child(if narrow {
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
            })
            .child(card_divider(plain));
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
        .child(card_divider(plain))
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
        .child(card_divider(plain))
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
        .child(card_divider(plain))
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
        .pt(4.0)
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
        .child(card_divider(plain))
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

    let mut card = pixel_frame(plain, th.surface, 18.0, 10.0)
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
                "Sync your learned words and dictionaries across devices with your own sync server. You can also set this up later in SebType Configurator.",
                "通过你自己的同步服务器，在多台设备间同步学到的词和自定义词库。也可以稍后在 SebType 设置里开启。",
                "自分の同期サーバーを使って、学習した単語やユーザー辞書を端末間で同期できます。あとから SebType 設定で有効にすることもできます。",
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
            !busy,
            plain,
            &state.setup.edit_sync_password,
            |s| &mut s.setup.edit_sync_password,
            |s, _| submit_setup_sync(s),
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
        .pt(4.0)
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

    card.h_full()
        .min_h(0.0)
        .child(spacer())
        .child(card_divider(plain))
        .child(footer)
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
            "SebType 装好啦！",
            "SebType の準備ができました！",
        )
    } else if state.setup.ready_checks.is_empty() {
        t.tr("Checking…", "正在检查…", "確認しています…")
    } else {
        t.tr("Almost ready", "快好啦", "あと少しです")
    };

    let mut body = col()
        .w_full()
        .gap(8.0)
        .child(heading_text(title, state.locale, 22.0, plain).color(th.key));

    if !state.setup.ready && !state.setup.ready_checks.is_empty() {
        body = body.child(
            text(t.tr(
                "Still to do, so SebType types in every app:",
                "还差这些，SebType 就能在所有应用里打字：",
                "SebType をどのアプリでも使うには、あと次の操作が必要です：",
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
            .child(card_divider(plain))
            .child(tip_row(
                "Win+Space",
                t.tr(
                    "Switch EN → 中 → あ",
                    "切换 EN → 中 → あ",
                    "EN → 中 → あ を切り替え",
                ),
                plain,
            ))
            .child(tip_row(
                "Shift",
                t.tr(
                    "Tap for quick English in 中文 or 日本語",
                    "在中文或日本語里轻按一下临时输入英文",
                    "中国語や日本語で軽く押すと一時的に英語入力",
                ),
                plain,
            ))
            .child(tip_row(
                "Ctrl+Shift+F",
                t.tr("Switch 简 ↔ 繁", "切换简 ↔ 繁", "簡体 ↔ 繁体 を切り替え"),
                plain,
            ))
            .child(tip_row(
                "Alt+`",
                t.tr("Switch あ ↔ ア", "切换 あ ↔ ア", "あ ↔ ア を切り替え"),
                plain,
            ));
    }

    let footer = row()
        .w_full()
        .pt(4.0)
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
        .child(card_divider(plain))
        .child(footer)
}
