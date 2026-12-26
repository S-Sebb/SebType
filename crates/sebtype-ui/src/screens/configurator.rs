//! Responsive SebType Configurator screens (`Languages`, `Keyboard`, `Theme`, `Privacy`,
//! `Sync & backup`, `About`, plus sub-pages `Fuzzy pinyin`, `My words (中文/日本語)`, and
//! `Server and login`) aligned with SebChat `v0.10.2`'s Picnic design system.

use rune::a11y::Action as A11yAction;
use rune::{
    Anim, Cursor, El, ScrollSpec, SecretInput, Span, TextEdit, col, el, rich, row, spacer, text,
};

use crate::art::icons;
use crate::i18n::{Locale, Strs};
use crate::model::{
    ConfirmDialog, NoteLine, NoteSpan, Page, SubPage, SyncCheck, SyncStatus, UiEvent, UiState,
    UpdateStatus, word_matches,
};
use crate::screens::ViewCtx;
use crate::theme::{metrics, motion, palette, typo};
use crate::widgets::{
    ButtonOpts, candidate_sample, card_divider, cloth_surface, heading_text, info_box, kbd_cap,
    nav_row, picnic_scroll_pane, picnic_scroll_pane_tail, pixel_button, pixel_frame,
    pixel_switch_touch, progress_bar_flex, screen_header, secret_field_submit, section_tag,
    segmented_row, settings_row, status_mark, tag_pill, text_field, text_field_submit,
};

fn on_content_tail_gap(s: &mut UiState, far: bool) -> bool {
    if !far
        && s.page == Page::About
        && s.sub == SubPage::None
        && s.releases_has_more
        && !s.releases_loading
    {
        s.releases_loading = true;
        s.emit(UiEvent::LoadMoreReleases);
        return true;
    }
    false
}

fn page_title(page: Page, t: &Strs) -> &'static str {
    match page {
        Page::Languages => t.tr("Languages", "语言", "言語"),
        Page::Keyboard => t.tr("Keyboard", "键盘", "キーボード"),
        Page::Theme => t.tr("Theme", "主题", "テーマ"),
        Page::Privacy => t.tr("Privacy", "隐私", "プライバシー"),
        Page::Sync => t.tr("Sync & backup", "同步与备份", "同期とバックアップ"),
        Page::About => t.tr("About", "关于", "情報"),
    }
}

fn active_heading(page: Page, sub: SubPage, t: &Strs) -> String {
    match sub {
        SubPage::None => page_title(page, t).to_string(),
        SubPage::FuzzyPinyin => t
            .tr("Fuzzy pinyin", "模糊拼音", "あいまいピンイン")
            .to_string(),
        SubPage::ZhWords => format!("{} · 中文", t.tr("My words", "我的词语", "自分の単語")),
        SubPage::JaWords => format!("{} · 日本語", t.tr("My words", "我的词语", "自分の単語")),
        SubPage::SyncLogin => t
            .tr("Server and login", "服务器和登录", "サーバーとログイン")
            .to_string(),
    }
}

pub fn view(state: &UiState, ctx: &ViewCtx) -> El {
    let t = Strs::new(state.locale);
    let narrow = ctx.layout.is_narrow();
    let mobile = ctx.layout.is_mobile();
    let heading_text_str = active_heading(state.page, state.sub, &t);

    let header = if narrow {
        if state.narrow_page_open || state.sub != SubPage::None {
            screen_header(
                "configurator-back",
                &heading_text_str,
                state.locale,
                mobile,
                false,
                |s| {
                    if s.sub != SubPage::None {
                        s.sub = SubPage::None;
                    } else {
                        s.narrow_page_open = false;
                    }
                },
            )
        } else {
            let bank = icons();
            row()
                .key("mobile-configurator-header")
                .w_full()
                .items_center()
                .gap(10.0)
                .child(bank.mascot_view(34.0))
                .child(
                    heading_text(t.tr("Settings", "设置", "設定"), state.locale, 22.0, false)
                        .color(palette::INK),
                )
        }
    } else {
        let mut right_head = row().grow(1.0).min_w(0.0).items_center().gap(10.0);
        if state.sub != SubPage::None {
            let bank = icons();
            let back_label = t.tr("Back", "返回", "戻る");
            right_head = right_head.child(pixel_button(
                ButtonOpts {
                    key: "subpage-back",
                    label: back_label,
                    icon: Some(&bank.previous),
                    icon_scale: 2.0,
                    compact: true,
                    mobile,
                    locale: state.locale,
                    ..ButtonOpts::secondary("subpage-back", back_label, state.locale)
                },
                |s| s.sub = SubPage::None,
            ));
        }
        right_head = right_head.child(
            heading_text(&heading_text_str, state.locale, 22.0, false)
                .key("configurator-section-heading")
                .color(palette::INK),
        );

        row()
            .key("configurator-desktop-header")
            .w_full()
            .items_center()
            .gap(16.0)
            .child(
                row().w(metrics::SETTINGS_SIDEBAR_W).items_center().child(
                    heading_text(t.tr("Settings", "设置", "設定"), state.locale, 22.0, false)
                        .color(palette::INK),
                ),
            )
            .child(right_head)
    };

    let sidebar = build_sidebar(state, &t, narrow);
    let content_w = if narrow {
        (ctx.width - 28.0 - 4.0).max(0.0)
    } else {
        let bar_pad = if mobile { 4.0 } else { 24.0 };
        (ctx.width - 28.0 - metrics::SETTINGS_SIDEBAR_W - 16.0 - bar_pad)
            .clamp(0.0, metrics::SETTINGS_CONTENT_MAX_W)
    };
    let content = build_active_content(state, &t, ctx, content_w);

    let body = if narrow {
        if state.narrow_page_open || state.sub != SubPage::None {
            el().key(format!("cfg-narrow-{:?}-{:?}", state.page, state.sub))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .animated_changes()
                .transition(motion::screen_enter(28.0, 0.0))
                .transition_motion(motion::ENTER_TWEEN, Anim::INSTANT)
                .child(
                    col()
                        .mount_whole()
                        .instant_changes()
                        .w_full()
                        .h_full()
                        .min_h(0.0)
                        .pr(4.0)
                        .scroll(ScrollSpec::default())
                        .on_scroll_tail_gap_if(180.0, on_content_tail_gap)
                        .child(content),
                )
        } else {
            el().key("cfg-narrow-list")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .animated_changes()
                .transition(motion::screen_enter(-28.0, 0.0))
                .transition_motion(motion::ENTER_TWEEN, Anim::INSTANT)
                .child(
                    col()
                        .mount_whole()
                        .instant_changes()
                        .w_full()
                        .h_full()
                        .min_h(0.0)
                        .pr(4.0)
                        .scroll(ScrollSpec::default())
                        .child(sidebar),
                )
        }
    } else {
        let desktop_bar = !mobile;
        let animated_content = el()
            .key(format!("cfg-sec-{:?}-{:?}", state.page, state.sub))
            .w_full()
            .animated_changes()
            .transition(motion::screen_enter(0.0, 12.0))
            .transition_motion(motion::ENTER_TWEEN, Anim::INSTANT)
            .child(content.mount_whole().instant_changes());
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(16.0)
            .child(
                picnic_scroll_pane(
                    "configurator-sidebar-scroll",
                    desktop_bar,
                    col()
                        .w_full()
                        .pr(if desktop_bar { 22.0 } else { 4.0 })
                        .pb(4.0)
                        .child(sidebar),
                )
                .w(metrics::SETTINGS_SIDEBAR_W)
                .h_full()
                .min_h(0.0),
            )
            .child(
                picnic_scroll_pane_tail(
                    "configurator-content-scroll",
                    desktop_bar,
                    Some((180.0, on_content_tail_gap)),
                    col()
                        .w_full()
                        .pr(if desktop_bar { 24.0 } else { 4.0 })
                        .pb(4.0)
                        .child(animated_content),
                )
                .grow(1.0)
                .max_w(metrics::SETTINGS_CONTENT_MAX_W + if desktop_bar { 24.0 } else { 4.0 })
                .min_w(0.0)
                .h_full()
                .min_h(0.0),
            )
    };

    let main_col = col()
        .key("configurator-screen")
        .w_full()
        .h_full()
        .min_h(0.0)
        .pt(ctx.top_pad(12.0))
        .pb(ctx.bottom_pad(12.0))
        .pl(ctx.left_pad(14.0))
        .pr(ctx.right_pad(14.0))
        .gap(12.0)
        .child(header)
        .child(body);

    let mut surface = cloth_surface(false, main_col);

    if let Some(dialog) = &state.confirm {
        surface = surface.child(confirm_modal(dialog, state.locale));
    }

    surface
}

fn build_sidebar(state: &UiState, t: &Strs, narrow: bool) -> El {
    let bank = icons();
    let update_available = state.update_status == UpdateStatus::Available;

    let mut bg_col = col()
        .key("configurator-sidebar-bg")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .gap(4.0);
    let mut fg_col = col().key("configurator-sidebar-fg").w_full().gap(4.0);

    for &page in Page::ALL {
        let selected = !narrow && page == state.page;
        let label_str = page_title(page, t);
        let key = format!("nav-{page:?}").to_lowercase();
        let icon = match page {
            Page::Languages => bank.globe.view(2.0),
            Page::Keyboard => bank.keyboard.view(2.0),
            Page::Theme => bank.palette.view(2.0),
            Page::Privacy => bank.lock.view(2.0),
            Page::Sync => bank.sync.view(2.0),
            Page::About => bank.info.view(2.0),
        };

        if !narrow {
            let mut slot = el()
                .key(format!("nav-slot-{page:?}").to_lowercase())
                .w_full()
                .h(metrics::SETTINGS_ROW_MIN_H);
            if selected {
                slot = slot.child(
                    el().key("nav-active-bg")
                        .animated_changes()
                        .matched("configurator-nav-active")
                        .matched_in_place()
                        .matched_motion(motion::SNAP)
                        .w_full()
                        .h_full()
                        .radius(10.0)
                        .fill(palette::PINK)
                        .border(1.5, palette::KEY_HIGH)
                        .child(
                            el().pin(
                                Some(4.0),
                                Some((metrics::SETTINGS_ROW_MIN_H - 22.0) * 0.5),
                                None,
                                None,
                            )
                            .size(4.0, 22.0)
                            .radius(2.0)
                            .fill(palette::KEY),
                        ),
                );
            }
            bg_col = bg_col.child(slot);
        }

        let mut content_row = row()
            .w_full()
            .h(metrics::SETTINGS_ROW_MIN_H)
            .pl(14.0)
            .pr(10.0)
            .py(6.0)
            .items_center()
            .gap(10.0)
            .child(el().size(26.0, 24.0).center().child(icon))
            .child(
                text(label_str)
                    .font(if selected {
                        typo::card_title()
                    } else {
                        typo::body()
                    })
                    .color(palette::INK)
                    .grow(1.0)
                    .min_w(0.0)
                    .single_line(),
            );

        if page == Page::About && update_available {
            content_row = content_row.child(
                el().key("nav-updates-dot")
                    .size(8.0, 8.0)
                    .fill(palette::KEY)
                    .border(1.0, palette::OUTLINE),
            );
        }
        if narrow {
            content_row = content_row.child(bank.chevron.view(2.0));
        }

        let mut item = el()
            .key(key)
            .role("button")
            .label(label_str.to_string())
            .focusable(true)
            .w_full()
            .h(metrics::SETTINGS_ROW_MIN_H)
            .radius(10.0)
            .press_offset(0.0, 1.5)
            .press_brightness(0.96)
            .press_motion(motion::PRESS_DOWN, motion::SNAP)
            .focus_ring(2.0, 2.0, palette::ACCENT)
            .hit()
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut UiState| s.navigate(page))
            .on_a11y_action(move |s: &mut UiState, _k: &str, action: A11yAction, _| {
                if action == A11yAction::Click {
                    s.navigate(page);
                    true
                } else {
                    false
                }
            });
        if !selected {
            item = item.hover_fill(palette::WASH);
        }
        fg_col = fg_col.child(item.child(content_row));
    }

    let mut stack = el().w_full();
    if !narrow {
        stack = stack.child(bg_col);
    }
    stack = stack.child(fg_col);

    pixel_frame(false, palette::SURFACE, 8.0, 0.0)
        .key("configurator-sidebar")
        .w_full()
        .child(stack)
}

fn build_active_content(state: &UiState, t: &Strs, ctx: &ViewCtx, content_w: f32) -> El {
    let pane = col().w_full().gap(metrics::SETTINGS_SECTION_GAP).pb(4.0);
    let narrow = ctx.layout.is_narrow();
    let mobile = ctx.layout.is_mobile();
    // Drive inner row stacking from the actual content pane width so 620–760px desktop windows
    // never overflow controls or clip into the scrollbar gutter.
    let compact = narrow || content_w < 460.0;
    let stack_themes = narrow || content_w < 500.0;

    match (state.page, state.sub) {
        (Page::Languages, SubPage::FuzzyPinyin) => pane.child(fuzzy_page(state, t, mobile)),
        (Page::Languages, SubPage::ZhWords) => pane.child(zh_words_page(state, t, compact, mobile)),
        (Page::Languages, SubPage::JaWords) => pane.child(ja_words_page(state, t, compact, mobile)),
        (Page::Languages, _) => pane.child(languages_page(state, t, compact, mobile)),
        (Page::Keyboard, _) => pane.child(keyboard_page(state, t, compact, mobile)),
        (Page::Theme, _) => pane.child(theme_page(state, t, stack_themes)),
        (Page::Privacy, _) => pane.child(privacy_page(state, t, mobile)),
        (Page::Sync, SubPage::SyncLogin) => pane.child(sync_login_page(state, t, mobile)),
        (Page::Sync, _) => pane.child(sync_page(state, t, compact, mobile)),
        (Page::About, _) => pane.child(about_page(state, t, compact, mobile)),
    }
}

// --- Page 0: Languages ---

fn languages_page(state: &UiState, t: &Strs, compact: bool, mobile: bool) -> El {
    let bank = icons();
    let tip = if mobile || state.system == "Android" {
        t.tr(
            "Tap the globe key on the keyboard to switch languages. Use the arrows to reorder.",
            "点击键盘上的地球键切换语言。用箭头可调整顺序。",
            "キーボードの地球儀キーで言語を切り替えます。矢印で並べ替えます。",
        )
    } else if state.system == "Windows" {
        t.tr(
            "Win+Space switches between the languages that are on, in this order. Use the arrows to reorder.",
            "按 Win+Space 在已开启的语言之间按此顺序切换。用箭头可调整顺序。",
            "Win+Space で、オンの言語をこの順に切り替えます。矢印で並べ替えます。",
        )
    } else {
        t.tr(
            "Win+Space switches between the first language and the other one you used last; pick the others from the tray menu. Use the arrows to reorder.",
            "按 Win+Space 在第一个语言和上次用的另一种语言之间切换，其他语言从托盘菜单选。用箭头可调整顺序。",
            "Win+Space で、最初の言語と前回使ったもう 1 つの言語を切り替えます。ほかの言語はトレイのメニューから選びます。矢印で並べ替えます。",
        )
    };

    let langs_on = state.langs_on_count();
    let len = state.langs.len();
    let mut langs_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("languages-list-card")
        .w_full();

    for (i, item) in state.langs.iter().enumerate() {
        if i > 0 {
            langs_card = langs_card.child(card_divider(false));
        }
        let name = Strs::lang_name(&item.id);
        let detail = t.lang_detail(&item.id);
        let can_toggle = state.langs_ready && !(item.on && langs_on <= 1);
        let can_up = state.langs_ready && i > 0;
        let can_down = state.langs_ready && i + 1 < len;
        let up_key = format!("lang-up-{}", item.id);
        let down_key = format!("lang-down-{}", item.id);
        let sw_key = format!("lang-switch-{}", item.id);
        let move_up_label = format!(
            "{} ({})",
            t.fmt1("Move {}", "移动 {}", "{} を移動", name),
            t.tr("Move up", "上移", "上へ移動")
        );
        let move_down_label = format!(
            "{} ({})",
            t.fmt1("Move {}", "移动 {}", "{} を移動", name),
            t.tr("Move down", "下移", "下へ移動")
        );

        let reorder = row()
            .items_center()
            .gap(4.0)
            .child(pixel_button(
                ButtonOpts {
                    key: &up_key,
                    label: "",
                    a11y_label: Some(&move_up_label),
                    icon: Some(&bank.up),
                    icon_scale: 2.0,
                    compact: true,
                    mobile,
                    enabled: can_up,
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
                    a11y_label: Some(&move_down_label),
                    icon: Some(&bank.down),
                    icon_scale: 2.0,
                    compact: true,
                    mobile,
                    enabled: can_down,
                    locale: state.locale,
                    ..ButtonOpts::secondary(&down_key, "", state.locale)
                },
                move |s| {
                    if i + 1 < s.langs.len() {
                        s.langs.swap(i, i + 1);
                        s.emit(UiEvent::MoveLang { from: i, to: i + 1 });
                    }
                },
            ));

        let lang_row = row()
            .key(format!("lang-row-{}", item.id))
            .w_full()
            .min_h(metrics::SETTINGS_ROW_MIN_H)
            .items_center()
            .gap(10.0)
            .child(reorder)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(name).font(typo::body()).color(palette::INK))
                    .child(
                        text(detail)
                            .font(typo::status())
                            .color(palette::MUTED)
                            .wrap(),
                    ),
            )
            .child(pixel_switch_touch(
                &sw_key,
                name,
                item.on,
                false,
                mobile,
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

        langs_card = langs_card.child(lang_row);
    }

    // Chinese card
    let fuzzy_sum = state.fuzzy_summary();
    let fuzzy_detail = if fuzzy_sum.is_empty() {
        t.tr("Off", "关", "オフ").to_string()
    } else {
        fuzzy_sum
    };
    let script_seg = segmented_row(
        "zh-script",
        &[("简体", false), ("繁體", true)],
        state.zh_traditional,
        state.zh_available,
        mobile,
        state.locale,
        false,
        true,
        |s, trad| {
            if s.zh_traditional != trad {
                s.zh_traditional = trad;
                s.emit(UiEvent::ZhChanged);
            }
        },
    );
    let script_sub = if mobile || state.system == "Android" {
        t.tr(
            "Switch anytime from the keyboard toolbar",
            "随时可从键盘工具栏切换",
            "キーボードのツールバーからいつでも切り替え",
        )
    } else {
        t.tr(
            "Ctrl+Shift+F switches at any time",
            "随时可按 Ctrl+Shift+F 切换",
            "Ctrl+Shift+F でいつでも切り替え",
        )
    };
    let script_row = if compact {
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
                        text(script_sub)
                            .font(typo::status())
                            .color(palette::MUTED)
                            .wrap(),
                    ),
            )
            .child(script_seg)
    } else {
        settings_row(
            t.tr("Default characters", "默认字形", "既定の字体"),
            Some(script_sub),
            state.zh_available,
            false,
            script_seg,
        )
    };

    let zh_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("languages-zh-card")
        .w_full()
        .child(script_row)
        .child(card_divider(false))
        .child(settings_row(
            t.tr("Full-width punctuation", "全角标点", "全角句読点"),
            Some(t.tr(
                "，。？ instead of , . ?",
                "输入 ，。？ 而不是 , . ?",
                ", . ? の代わりに ，。？",
            )),
            state.zh_available,
            false,
            pixel_switch_touch(
                "zh-full-punct-switch",
                t.tr("Full-width punctuation", "全角标点", "全角句読点"),
                state.zh_full_punct,
                false,
                mobile,
                state.zh_available,
                false,
                |s| {
                    s.zh_full_punct = !s.zh_full_punct;
                    s.emit(UiEvent::ZhChanged);
                },
            ),
        ))
        .child(card_divider(false))
        .child(settings_row(
            t.tr("Emoji in candidates", "候选词中显示表情", "候補に絵文字"),
            Some(t.tr(
                "An emoji next to words that have one",
                "在有对应表情的词旁显示表情",
                "絵文字がある単語の横に絵文字を表示",
            )),
            state.zh_available,
            false,
            pixel_switch_touch(
                "zh-emoji-switch",
                t.tr("Emoji in candidates", "候选词中显示表情", "候補に絵文字"),
                state.zh_emoji,
                false,
                mobile,
                state.zh_available,
                false,
                |s| {
                    s.zh_emoji = !s.zh_emoji;
                    s.emit(UiEvent::ZhChanged);
                },
            ),
        ))
        .child(card_divider(false))
        .child(nav_row(
            "nav-fuzzy-pinyin",
            t.tr("Fuzzy pinyin", "模糊拼音", "あいまいピンイン"),
            &fuzzy_detail,
            state.zh_available,
            false,
            |s| s.open_sub(SubPage::FuzzyPinyin),
        ))
        .child(card_divider(false))
        .child(nav_row(
            "nav-zh-words",
            t.tr("My words", "我的词语", "自分の単語"),
            t.tr(
                "Your own words, first when you type their pinyin",
                "你自己的词，输入其拼音时排在首位",
                "自分で追加した単語。そのピンインで最初に出ます",
            ),
            state.zh_available,
            false,
            |s| s.open_sub(SubPage::ZhWords),
        ));

    // Japanese card
    let ja_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("languages-ja-card")
        .w_full()
        .child(settings_row(
            t.tr("Half-width space", "半角空格", "半角スペース"),
            Some(t.tr(
                "Space always types a half-width space",
                "空格键总是输入半角空格",
                "スペースキーで常に半角スペースを入力",
            )),
            state.ja_available,
            false,
            pixel_switch_touch(
                "ja-half-space-switch",
                t.tr("Half-width space", "半角空格", "半角スペース"),
                state.ja_half_space,
                false,
                mobile,
                state.ja_available,
                false,
                |s| {
                    s.ja_half_space = !s.ja_half_space;
                    s.emit(UiEvent::JaChanged);
                },
            ),
        ))
        .child(card_divider(false))
        .child(nav_row(
            "nav-ja-words",
            t.tr("My words", "我的词语", "自分の単語"),
            t.tr(
                "Your own words, first when you type their reading",
                "你自己的词，输入其读音时排在首位",
                "自分で追加した単語。その読みで最初に出ます",
            ),
            state.ja_available,
            false,
            |s| s.open_sub(SubPage::JaWords),
        ));

    // English card
    let en_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("languages-en-card")
        .w_full()
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text(if mobile || state.system == "Android" {
                        t.tr("English keyboard", "英文键盘", "英語キーボード")
                    } else {
                        t.tr(
                            "The system's US keyboard",
                            "系统美式键盘",
                            "システムの US キーボード",
                        )
                    })
                    .font(typo::body())
                    .color(palette::INK),
                )
                .child(
                    text(if mobile || state.system == "Android" {
                        t.tr(
                            "QWERTY English with SebType suggestions and emoji",
                            "QWERTY 英文键盘，带 SebType 联想与表情",
                            "SebType の予測候補と絵文字付きの QWERTY 英語キーボード",
                        )
                    } else {
                        t.tr(
                            "English on the PC is the plain keyboard, without SebType's extras",
                            "电脑上的英文是普通键盘输入，没有 SebType 的额外功能",
                            "PC の英語は普通のキーボード入力で、SebType の追加機能はありません",
                        )
                    })
                    .font(typo::status())
                    .color(palette::MUTED)
                    .wrap(),
                ),
        );

    col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(info_box(tip, false))
        .child(langs_card)
        .child(section_tag("中文", false))
        .child(zh_card)
        .child(section_tag("日本語", false))
        .child(ja_card)
        .child(section_tag("English", false))
        .child(en_card)
}

// --- SubPage: Fuzzy pinyin ---

fn fuzzy_page(state: &UiState, t: &Strs, mobile: bool) -> El {
    let mut card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("fuzzy-card")
        .w_full();
    for (i, item) in state.fuzzy.iter().enumerate() {
        if i > 0 {
            card = card.child(card_divider(false));
        }
        let key = format!("fuzzy-switch-{i}");
        card = card.child(settings_row(
            &item.label,
            None,
            true,
            false,
            pixel_switch_touch(
                &key,
                &item.label,
                item.on,
                false,
                mobile,
                true,
                false,
                move |s| {
                    if let Some(f) = s.fuzzy.get_mut(i) {
                        let next = !f.on;
                        f.on = next;
                        s.emit(UiEvent::FuzzyChanged { index: i, on: next });
                    }
                },
            ),
        ));
    }
    col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(info_box(
            t.tr(
                "Sounds that are easy to mix up count as one, so zi also gives 知.",
                "把容易混淆的音当作同一个音，例如打 zi 也能出“知”。",
                "混同しやすい音を同じ音として扱います。例えば zi でも「知」が出ます。",
            ),
            false,
        ))
        .child(card)
}

// --- SubPage: My words · 中文 ---

fn submit_zh_add(s: &mut UiState) {
    let word = s.edit_zh_add_word.text.clone();
    let code = s.edit_zh_add_code.text.clone();
    if word.trim().is_empty() || code.trim().is_empty() {
        return;
    }
    s.emit(UiEvent::AddZhWord { word, code });
}

fn zh_words_page(state: &UiState, t: &Strs, compact: bool, mobile: bool) -> El {
    let word_ph = t.fmt1("Word, e.g. {}", "词语，例如 {}", "単語（例：{}）", "小明");
    let code_ph = t.fmt1(
        "Pinyin, e.g. {}",
        "拼音，例如 {}",
        "ピンイン（例：{}）",
        "xiaoming",
    );
    let can_add = !state.edit_zh_add_word.text.trim().is_empty()
        && !state.edit_zh_add_code.text.trim().is_empty();

    let word_input = text_field(
        "zh-add-word",
        "",
        &word_ph,
        true,
        false,
        &state.edit_zh_add_word,
        |s| &mut s.edit_zh_add_word,
    );
    let code_input = text_field_submit(
        "zh-add-code",
        "",
        &code_ph,
        true,
        false,
        &state.edit_zh_add_code,
        |s| &mut s.edit_zh_add_code,
        |s, _| submit_zh_add(s),
    );
    let add_btn = pixel_button(
        ButtonOpts {
            key: "zh-add-btn",
            label: t.tr("Add", "添加", "追加"),
            primary: true,
            compact: true,
            mobile,
            enabled: can_add,
            locale: state.locale,
            ..ButtonOpts::primary("zh-add-btn", t.tr("Add", "添加", "追加"), state.locale)
        },
        submit_zh_add,
    );

    let add_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("zh-words-add-card")
        .w_full()
        .child(if compact {
            col()
                .w_full()
                .gap(8.0)
                .child(word_input)
                .child(code_input)
                .child(row().w_full().child(spacer()).child(add_btn))
        } else {
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(el().grow(1.0).min_w(0.0).child(word_input))
                .child(el().grow(1.0).min_w(0.0).child(code_input))
                .child(add_btn)
        });

    let mut page = col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(info_box(
            t.tr(
                "Your own words, such as names. They come first when you type their pinyin.",
                "你自己的词，例如名字。输入它的拼音时，它排在第一位。",
                "名前など、自分で追加する単語です。そのピンインを入力すると最初に出ます。",
            ),
            false,
        ))
        .child(add_card);

    if !state.zh_words.is_empty() {
        let mut list_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
            .key("zh-words-list-card")
            .w_full()
            .child(text_field(
                "zh-words-search",
                "",
                t.tr(
                    "Search: word or pinyin",
                    "搜索：词语或拼音",
                    "検索：単語またはピンイン",
                ),
                true,
                false,
                &state.edit_zh_query,
                |s| &mut s.edit_zh_query,
            ));

        let query = &state.edit_zh_query.text;
        for (i, w) in state.zh_words.iter().enumerate() {
            if !word_matches(query, &w.word, &w.code) {
                continue;
            }
            list_card = list_card.child(card_divider(false));
            if state.zh_editing == Some(i) {
                let can_save = !state.edit_zh_edit_word.text.trim().is_empty()
                    && !state.edit_zh_edit_code.text.trim().is_empty();
                let save_cb = move |s: &mut UiState| {
                    let word = s.edit_zh_edit_word.text.clone();
                    let code = s.edit_zh_edit_code.text.clone();
                    if !word.trim().is_empty() && !code.trim().is_empty() {
                        s.emit(UiEvent::EditZhWord {
                            index: i,
                            word,
                            code,
                        });
                    }
                };
                let edit_w = text_field_submit(
                    "zh-edit-word",
                    "",
                    t.tr("Word", "词语", "単語"),
                    true,
                    false,
                    &state.edit_zh_edit_word,
                    |s| &mut s.edit_zh_edit_word,
                    move |s, _| save_cb(s),
                );
                let edit_c = text_field_submit(
                    "zh-edit-code",
                    "",
                    t.tr("Pinyin", "拼音", "ピンイン"),
                    true,
                    false,
                    &state.edit_zh_edit_code,
                    |s| &mut s.edit_zh_edit_code,
                    move |s, _| save_cb(s),
                );
                let btns = row()
                    .items_center()
                    .gap(8.0)
                    .child(pixel_button(
                        ButtonOpts {
                            key: "zh-edit-save",
                            label: t.tr("Save", "保存", "保存"),
                            primary: true,
                            compact: true,
                            enabled: can_save,
                            locale: state.locale,
                            ..ButtonOpts::primary(
                                "zh-edit-save",
                                t.tr("Save", "保存", "保存"),
                                state.locale,
                            )
                        },
                        save_cb,
                    ))
                    .child(pixel_button(
                        ButtonOpts {
                            key: "zh-edit-cancel",
                            label: t.tr("Cancel", "取消", "キャンセル"),
                            compact: true,
                            locale: state.locale,
                            ..ButtonOpts::secondary(
                                "zh-edit-cancel",
                                t.tr("Cancel", "取消", "キャンセル"),
                                state.locale,
                            )
                        },
                        |s| s.zh_editing = None,
                    ));
                let editor = if compact {
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(edit_w)
                        .child(edit_c)
                        .child(row().w_full().child(spacer()).child(btns))
                } else {
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(el().grow(1.0).min_w(0.0).child(edit_w))
                        .child(el().grow(1.0).min_w(0.0).child(edit_c))
                        .child(btns)
                };
                list_card = list_card.child(editor);
            } else {
                let edit_key = format!("zh-word-edit-{i}");
                let del_key = format!("zh-word-del-{i}");
                let cur_word = w.word.clone();
                let cur_code = w.code.clone();
                list_card = list_card.child(settings_row(
                    &w.word,
                    Some(&w.code),
                    true,
                    false,
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(pixel_button(
                            ButtonOpts {
                                key: &edit_key,
                                label: t.tr("Edit", "编辑", "編集"),
                                compact: true,
                                locale: state.locale,
                                ..ButtonOpts::secondary(
                                    &edit_key,
                                    t.tr("Edit", "编辑", "編集"),
                                    state.locale,
                                )
                            },
                            move |s| {
                                s.edit_zh_edit_word = TextEdit::new(cur_word.clone());
                                s.edit_zh_edit_code = TextEdit::new(cur_code.clone());
                                s.zh_editing = Some(i);
                            },
                        ))
                        .child(pixel_button(
                            ButtonOpts {
                                key: &del_key,
                                label: t.tr("Delete", "删除", "削除"),
                                compact: true,
                                locale: state.locale,
                                ..ButtonOpts::secondary(
                                    &del_key,
                                    t.tr("Delete", "删除", "削除"),
                                    state.locale,
                                )
                            },
                            move |s| {
                                s.zh_editing = None;
                                s.emit(UiEvent::RemoveZhWord(i));
                            },
                        )),
                ));
            }
        }
        page = page.child(list_card);
    }

    page
}

// --- SubPage: My words · 日本語 ---

fn submit_ja_add(s: &mut UiState) {
    let reading = s.edit_ja_add_reading.text.clone();
    let word = s.edit_ja_add_word.text.clone();
    let pos = s.ja_add_pos;
    if reading.trim().is_empty() || word.trim().is_empty() {
        return;
    }
    s.emit(UiEvent::AddJaWord { reading, word, pos });
}

fn ja_words_page(state: &UiState, t: &Strs, compact: bool, mobile: bool) -> El {
    let pos_labels = t.ja_pos_labels();
    let pos_opts: Vec<(&str, usize)> = pos_labels
        .iter()
        .enumerate()
        .map(|(i, &l)| (l, i))
        .collect();
    let can_add = !state.edit_ja_add_reading.text.trim().is_empty()
        && !state.edit_ja_add_word.text.trim().is_empty();

    let reading_input = text_field(
        "ja-add-reading",
        "",
        t.tr("Reading (hiragana)", "读音（平假名）", "読み（ひらがな）"),
        true,
        false,
        &state.edit_ja_add_reading,
        |s| &mut s.edit_ja_add_reading,
    );
    let word_input = text_field_submit(
        "ja-add-word",
        "",
        t.tr("Word", "词语", "単語"),
        true,
        false,
        &state.edit_ja_add_word,
        |s| &mut s.edit_ja_add_word,
        |s, _| submit_ja_add(s),
    );
    let add_btn = pixel_button(
        ButtonOpts {
            key: "ja-add-btn",
            label: t.tr("Add", "添加", "追加"),
            primary: true,
            compact: true,
            mobile,
            enabled: can_add,
            locale: state.locale,
            ..ButtonOpts::primary("ja-add-btn", t.tr("Add", "添加", "追加"), state.locale)
        },
        submit_ja_add,
    );

    let pos_row = if compact {
        col()
            .w_full()
            .gap(6.0)
            .child(segmented_row(
                "ja-add-pos-a",
                &pos_opts[..3],
                state.ja_add_pos,
                true,
                mobile,
                state.locale,
                false,
                false,
                |s, p| s.ja_add_pos = p,
            ))
            .child(segmented_row(
                "ja-add-pos-b",
                &pos_opts[3..],
                state.ja_add_pos,
                true,
                mobile,
                state.locale,
                false,
                false,
                |s, p| s.ja_add_pos = p,
            ))
    } else {
        segmented_row(
            "ja-add-pos",
            &pos_opts,
            state.ja_add_pos,
            true,
            mobile,
            state.locale,
            false,
            false,
            |s, p| s.ja_add_pos = p,
        )
    };

    let add_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("ja-words-add-card")
        .w_full()
        .child(if compact {
            col()
                .w_full()
                .gap(8.0)
                .child(reading_input)
                .child(word_input)
                .child(row().w_full().child(spacer()).child(add_btn))
        } else {
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(el().grow(1.0).min_w(0.0).child(reading_input))
                .child(el().grow(1.0).min_w(0.0).child(word_input))
                .child(add_btn)
        })
        .child(pos_row);

    let tip = t.fmt1(
        "Your own Japanese words. Readings are in hiragana, e.g. {}.",
        "你自己的日语词语。读音用平假名，例如 {}。",
        "自分で追加する日本語の単語です。読みはひらがなで入力します（例：{}）。",
        "せぶ → SebType",
    );

    let mut page = col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(info_box(&tip, false))
        .child(add_card);

    if !state.ja_words.is_empty() {
        let mut list_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
            .key("ja-words-list-card")
            .w_full()
            .child(text_field(
                "ja-words-search",
                "",
                t.tr(
                    "Search: word or reading",
                    "搜索：单词或读音",
                    "検索：単語または読み",
                ),
                true,
                false,
                &state.edit_ja_query,
                |s| &mut s.edit_ja_query,
            ));

        let query = &state.edit_ja_query.text;
        for (i, w) in state.ja_words.iter().enumerate() {
            if !word_matches(query, &w.word, &w.reading) {
                continue;
            }
            list_card = list_card.child(card_divider(false));
            if state.ja_editing == Some(i) {
                let can_save = !state.edit_ja_edit_reading.text.trim().is_empty()
                    && !state.edit_ja_edit_word.text.trim().is_empty();
                let save_cb = move |s: &mut UiState| {
                    let reading = s.edit_ja_edit_reading.text.clone();
                    let word = s.edit_ja_edit_word.text.clone();
                    let pos = s.ja_edit_pos;
                    if !reading.trim().is_empty() && !word.trim().is_empty() {
                        s.emit(UiEvent::EditJaWord {
                            index: i,
                            reading,
                            word,
                            pos,
                        });
                    }
                };
                let edit_r = text_field_submit(
                    "ja-edit-reading",
                    "",
                    t.tr("Reading (hiragana)", "读音（平假名）", "読み（ひらがな）"),
                    true,
                    false,
                    &state.edit_ja_edit_reading,
                    |s| &mut s.edit_ja_edit_reading,
                    move |s, _| save_cb(s),
                );
                let edit_w = text_field_submit(
                    "ja-edit-word",
                    "",
                    t.tr("Word", "词语", "単語"),
                    true,
                    false,
                    &state.edit_ja_edit_word,
                    |s| &mut s.edit_ja_edit_word,
                    move |s, _| save_cb(s),
                );
                let btns = row()
                    .items_center()
                    .gap(8.0)
                    .child(pixel_button(
                        ButtonOpts {
                            key: "ja-edit-save",
                            label: t.tr("Save", "保存", "保存"),
                            primary: true,
                            compact: true,
                            enabled: can_save,
                            locale: state.locale,
                            ..ButtonOpts::primary(
                                "ja-edit-save",
                                t.tr("Save", "保存", "保存"),
                                state.locale,
                            )
                        },
                        save_cb,
                    ))
                    .child(pixel_button(
                        ButtonOpts {
                            key: "ja-edit-cancel",
                            label: t.tr("Cancel", "取消", "キャンセル"),
                            compact: true,
                            locale: state.locale,
                            ..ButtonOpts::secondary(
                                "ja-edit-cancel",
                                t.tr("Cancel", "取消", "キャンセル"),
                                state.locale,
                            )
                        },
                        |s| s.ja_editing = None,
                    ));
                let edit_pos_row = if compact {
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(segmented_row(
                            "ja-edit-pos-a",
                            &pos_opts[..3],
                            state.ja_edit_pos,
                            true,
                            mobile,
                            state.locale,
                            false,
                            false,
                            |s, p| s.ja_edit_pos = p,
                        ))
                        .child(segmented_row(
                            "ja-edit-pos-b",
                            &pos_opts[3..],
                            state.ja_edit_pos,
                            true,
                            mobile,
                            state.locale,
                            false,
                            false,
                            |s, p| s.ja_edit_pos = p,
                        ))
                } else {
                    segmented_row(
                        "ja-edit-pos",
                        &pos_opts,
                        state.ja_edit_pos,
                        true,
                        mobile,
                        state.locale,
                        false,
                        false,
                        |s, p| s.ja_edit_pos = p,
                    )
                };
                let fields_row = if compact {
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(edit_r)
                        .child(edit_w)
                        .child(row().w_full().child(spacer()).child(btns))
                } else {
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(el().grow(1.0).min_w(0.0).child(edit_r))
                        .child(el().grow(1.0).min_w(0.0).child(edit_w))
                        .child(btns)
                };
                list_card = list_card.child(
                    col()
                        .w_full()
                        .gap(8.0)
                        .child(fields_row)
                        .child(edit_pos_row),
                );
            } else {
                let edit_key = format!("ja-word-edit-{i}");
                let del_key = format!("ja-word-del-{i}");
                let pos_name = pos_labels.get(w.pos).copied().unwrap_or(pos_labels[0]);
                let detail = format!("{} · {pos_name}", w.reading);
                let cur_reading = w.reading.clone();
                let cur_word = w.word.clone();
                let cur_pos = w.pos;
                list_card = list_card.child(settings_row(
                    &w.word,
                    Some(&detail),
                    true,
                    false,
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(pixel_button(
                            ButtonOpts {
                                key: &edit_key,
                                label: t.tr("Edit", "编辑", "編集"),
                                compact: true,
                                locale: state.locale,
                                ..ButtonOpts::secondary(
                                    &edit_key,
                                    t.tr("Edit", "编辑", "編集"),
                                    state.locale,
                                )
                            },
                            move |s| {
                                s.edit_ja_edit_reading = TextEdit::new(cur_reading.clone());
                                s.edit_ja_edit_word = TextEdit::new(cur_word.clone());
                                s.ja_edit_pos = cur_pos;
                                s.ja_editing = Some(i);
                            },
                        ))
                        .child(pixel_button(
                            ButtonOpts {
                                key: &del_key,
                                label: t.tr("Delete", "删除", "削除"),
                                compact: true,
                                locale: state.locale,
                                ..ButtonOpts::secondary(
                                    &del_key,
                                    t.tr("Delete", "删除", "削除"),
                                    state.locale,
                                )
                            },
                            move |s| {
                                s.ja_editing = None;
                                s.emit(UiEvent::RemoveJaWord(i));
                            },
                        )),
                ));
            }
        }
        page = page.child(list_card);
    }

    page
}

// --- Page 1: Keyboard ---

fn keyboard_page(state: &UiState, t: &Strs, compact: bool, mobile: bool) -> El {
    // Clip inside the card width so wide 9-candidate samples at large font sizes never overflow
    // the card border or slide into the scrollbar gutter on 620–760px windows.
    let sample_box = el()
        .w_full()
        .min_w(0.0)
        .min_h(if state.vertical { 260.0 } else { 76.0 })
        .clip_rounded(0.0)
        .child(row().items_start().child(candidate_sample(
            state.picnic,
            state.vertical,
            state.page_size,
            state.font_size as f32,
            state.pinyin_row,
        )));

    let page_size_seg = segmented_row(
        "kb-page-size",
        &[("5", 5), ("6", 6), ("7", 7), ("8", 8), ("9", 9)],
        state.page_size,
        true,
        mobile,
        state.locale,
        false,
        true,
        |s, sz| {
            if s.page_size != sz {
                s.page_size = sz;
                s.emit(UiEvent::CandidatesChanged);
            }
        },
    );
    let layout_seg = segmented_row(
        "kb-layout",
        &[
            (t.tr("Horizontal", "横排", "横"), false),
            (t.tr("Vertical", "竖排", "縦"), true),
        ],
        state.vertical,
        true,
        mobile,
        state.locale,
        false,
        false,
        |s, vert| {
            if s.vertical != vert {
                s.vertical = vert;
                s.emit(UiEvent::CandidatesChanged);
            }
        },
    );

    let font_size_str = state.font_size.to_string();
    let font_controls = row()
        .items_center()
        .gap(8.0)
        .child(pixel_button(
            ButtonOpts {
                key: "kb-font-dec",
                label: "A−",
                compact: true,
                mobile,
                enabled: state.font_size > 9,
                locale: state.locale,
                rubik_label: true,
                ..ButtonOpts::secondary("kb-font-dec", "A−", state.locale)
            },
            |s| {
                if s.font_size > 9 {
                    s.font_size -= 1;
                    s.emit(UiEvent::CandidatesChanged);
                }
            },
        ))
        .child(pixel_button(
            ButtonOpts {
                key: "kb-font-inc",
                label: "A+",
                compact: true,
                mobile,
                enabled: state.font_size < 24,
                locale: state.locale,
                rubik_label: true,
                ..ButtonOpts::secondary("kb-font-inc", "A+", state.locale)
            },
            |s| {
                if s.font_size < 24 {
                    s.font_size += 1;
                    s.emit(UiEvent::CandidatesChanged);
                }
            },
        ));

    let cand_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("keyboard-candidates-card")
        .w_full()
        .child(sample_box)
        .child(card_divider(false))
        .child(if compact {
            col()
                .w_full()
                .gap(8.0)
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text(t.tr("Candidates per page", "每页候选词", "1 ページの候補数"))
                                .font(typo::body())
                                .color(palette::INK),
                        )
                        .child(
                            text(t.tr("中文 and 日本語", "中文和日本語", "中文と日本語"))
                                .font(typo::status())
                                .color(palette::MUTED),
                        ),
                )
                .child(page_size_seg)
        } else {
            settings_row(
                t.tr("Candidates per page", "每页候选词", "1 ページの候補数"),
                Some(t.tr("中文 and 日本語", "中文和日本語", "中文と日本語")),
                true,
                false,
                page_size_seg,
            )
        })
        .child(card_divider(false))
        .child(if compact {
            col()
                .w_full()
                .gap(8.0)
                .child(
                    text(t.tr("Layout", "排列", "並び"))
                        .font(typo::body())
                        .color(palette::INK),
                )
                .child(layout_seg)
        } else {
            settings_row(
                t.tr("Layout", "排列", "並び"),
                None,
                true,
                false,
                layout_seg,
            )
        })
        .child(card_divider(false))
        .child(settings_row(
            t.tr("Font size", "字号", "文字サイズ"),
            Some(&font_size_str),
            true,
            false,
            font_controls,
        ))
        .child(card_divider(false))
        .child(settings_row(
            t.tr(
                "Pinyin above the candidates",
                "拼音显示在候选词上方",
                "ピンインを候補の上に表示",
            ),
            Some(t.tr(
                "中文 · Off: in the text you type into",
                "中文 · 关闭时显示在正在输入的文字中",
                "中文 · オフにすると入力中の文字の中に表示",
            )),
            true,
            false,
            pixel_switch_touch(
                "kb-pinyin-row-switch",
                t.tr(
                    "Pinyin above the candidates",
                    "拼音显示在候选词上方",
                    "ピンインを候補の上に表示",
                ),
                state.pinyin_row,
                false,
                mobile,
                true,
                false,
                |s| {
                    s.pinyin_row = !s.pinyin_row;
                    s.emit(UiEvent::CandidatesChanged);
                },
            ),
        ));

    let switch_label = if state.system == "Windows" {
        t.tr(
            "Switch language: EN → 中 → 日",
            "切换语言 EN → 中 → 日",
            "言語の切り替え EN → 中 → 日",
        )
    } else {
        t.tr(
            "Switch language: EN ⇄ the last 中 or 日",
            "切换语言 EN ⇄ 上次的 中 或 日",
            "言語の切り替え EN ⇄ 前回の 中 か 日",
        )
    };

    let shortcuts_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("keyboard-shortcuts-card")
        .w_full()
        .child(settings_row(
            switch_label,
            None,
            true,
            false,
            kbd_cap("Win+Space", false),
        ))
        .child(card_divider(false))
        .child(settings_row(
            t.tr(
                "English letters in 中文 or 日本語",
                "在中文或日本語里输入英文字母",
                "中文・日本語で英字を入力",
            ),
            Some(t.tr(
                "Tap Shift on its own",
                "单独轻按一下 Shift",
                "Shift だけを短く押す",
            )),
            true,
            false,
            kbd_cap("Shift", false),
        ))
        .child(card_divider(false))
        .child(settings_row(
            "日本語 あ ↔ ア",
            None,
            true,
            false,
            kbd_cap("Alt+`", false),
        ))
        .child(card_divider(false))
        .child(settings_row(
            "中文 简 ↔ 繁",
            None,
            true,
            false,
            kbd_cap("Ctrl+Shift+F", false),
        ));

    let mut page = col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(section_tag(
            t.tr("Candidate window", "候选窗", "候補ウィンドウ"),
            false,
        ))
        .child(cand_card);

    if !mobile && state.system != "Android" {
        page = page
            .child(section_tag(
                t.tr("Shortcuts", "快捷键", "ショートカット"),
                false,
            ))
            .child(shortcuts_card);
    }

    page
}

// --- Page 2: Theme ---

fn theme_choice_card(
    key: &'static str,
    title: &str,
    picnic: bool,
    selected: bool,
    pinyin_row: bool,
    on_pick: impl Fn(&mut UiState) + Clone + 'static,
) -> El {
    let bank = icons();
    let on_press_cb = on_pick.clone();
    let on_a11y_cb = on_pick;
    let fill = if selected {
        palette::PINK
    } else {
        palette::SURFACE
    };
    let radio = if selected {
        &bank.radio_on
    } else {
        &bank.radio_off
    };

    pixel_frame(false, fill, 14.0, 12.0)
        .key(key)
        .role("button")
        .label(title.to_string())
        .checked(selected)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .hit()
        .cursor(Cursor::Pointer)
        .hover_brightness(1.03)
        .press_offset(0.0, 2.0)
        .press_motion(motion::PRESS_DOWN, motion::SNAP)
        .focus_ring(2.0, 2.0, palette::ACCENT)
        .on_press(move |s: &mut UiState| on_press_cb(s))
        .on_a11y_action(move |s: &mut UiState, _k: &str, action: A11yAction, _| {
            if action == A11yAction::Click {
                on_a11y_cb(s);
                true
            } else {
                false
            }
        })
        .child(
            el().w_full()
                .min_h(76.0)
                .center()
                .clip_rounded(0.0)
                .child(candidate_sample(picnic, false, 3, 11.0, pinyin_row)),
        )
        .child(
            row()
                .w_full()
                .center()
                .items_center()
                .gap(8.0)
                .child(radio.view(2.0))
                .child(
                    text(title)
                        .font(if selected {
                            typo::card_title()
                        } else {
                            typo::body()
                        })
                        .color(palette::INK),
                ),
        )
}

fn theme_page(state: &UiState, t: &Strs, stack_cards: bool) -> El {
    let picnic_card = theme_choice_card(
        "theme-choice-picnic",
        "Picnic",
        true,
        state.picnic,
        state.pinyin_row,
        |s| {
            if !s.picnic {
                s.picnic = true;
                s.emit(UiEvent::ThemeChanged);
            }
        },
    );
    let system_card = theme_choice_card(
        "theme-choice-system",
        t.tr("System style", "系统样式", "システムのスタイル"),
        false,
        !state.picnic,
        state.pinyin_row,
        |s| {
            if s.picnic {
                s.picnic = false;
                s.emit(UiEvent::ThemeChanged);
            }
        },
    );

    let choices = if stack_cards {
        col()
            .w_full()
            .gap(12.0)
            .child(picnic_card)
            .child(system_card)
    } else {
        row()
            .w_full()
            .gap(12.0)
            .child(picnic_card)
            .child(system_card)
    };

    col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(section_tag(
            t.tr("Candidate window", "候选窗", "候補ウィンドウ"),
            false,
        ))
        .child(choices)
        .child(
            text(t.tr(
                "The candidate windows of 中文 and 日本語 both use this style.",
                "中文和日本語的候选窗都使用此样式。",
                "中文と日本語の候補ウィンドウはどちらもこのスタイルです。",
            ))
            .font(typo::status())
            .color(palette::MUTED)
            .wrap(),
        )
}

// --- Page 3: Privacy ---

fn privacy_page(state: &UiState, t: &Strs, mobile: bool) -> El {
    let learn_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("privacy-learn-card")
        .w_full()
        .child(settings_row(
            t.tr("Learn from my typing", "从我的输入中学习", "入力から学習"),
            Some(t.tr(
                "中文 and 日本語 remember the words you pick and put them first next time",
                "中文和日本語记住你选过的词，下次排在前面",
                "中文と日本語は選んだ単語を覚えて、次から先に出します",
            )),
            true,
            false,
            pixel_switch_touch(
                "privacy-learn-switch",
                t.tr("Learn from my typing", "从我的输入中学习", "入力から学習"),
                state.learn,
                false,
                mobile,
                true,
                false,
                |s| {
                    s.learn = !s.learn;
                    s.emit(UiEvent::LearnChanged);
                },
            ),
        ));

    let forget_label = t.tr("Forget…", "忘记…", "消去…");
    let forget_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("privacy-forget-card")
        .w_full()
        .child(settings_row(
            "中文（拼音）",
            Some(t.tr(
                "Deletes the words 中文（拼音） learned; your own words stay",
                "删除中文（拼音） 学到的词；你自己的词保留",
                "中文（拼音） が学習した単語を削除します。自分で追加した単語は残ります",
            )),
            state.zh_available,
            false,
            pixel_button(
                ButtonOpts {
                    key: "privacy-forget-zh",
                    label: forget_label,
                    compact: true,
                    enabled: state.zh_available,
                    locale: state.locale,
                    ..ButtonOpts::secondary("privacy-forget-zh", forget_label, state.locale)
                },
                |s| s.confirm = Some(ConfirmDialog::Forget("zh".into())),
            ),
        ))
        .child(card_divider(false))
        .child(settings_row(
            "中文（五笔）",
            Some(t.tr(
                "Deletes the words 中文（五笔） learned; your own words stay",
                "删除中文（五笔） 学到的词；你自己的词保留",
                "中文（五笔） が学習した単語を削除します。自分で追加した単語は残ります",
            )),
            state.zh_available,
            false,
            pixel_button(
                ButtonOpts {
                    key: "privacy-forget-wb",
                    label: forget_label,
                    compact: true,
                    enabled: state.zh_available,
                    locale: state.locale,
                    ..ButtonOpts::secondary("privacy-forget-wb", forget_label, state.locale)
                },
                |s| s.confirm = Some(ConfirmDialog::Forget("wb".into())),
            ),
        ))
        .child(card_divider(false))
        .child(settings_row(
            "日本語",
            Some(t.tr(
                "Deletes the words 日本語 learned; your own words stay",
                "删除日本語学到的词；你自己的词保留",
                "日本語が学習した単語を削除します。自分で追加した単語は残ります",
            )),
            state.ja_available,
            false,
            pixel_button(
                ButtonOpts {
                    key: "privacy-forget-ja",
                    label: forget_label,
                    compact: true,
                    enabled: state.ja_available,
                    locale: state.locale,
                    ..ButtonOpts::secondary("privacy-forget-ja", forget_label, state.locale)
                },
                |s| s.confirm = Some(ConfirmDialog::Forget("ja".into())),
            ),
        ));

    let mut page = col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(learn_card)
        .child(section_tag(
            t.tr("Forget learned words", "忘记学到的词", "学習した単語を消去"),
            false,
        ))
        .child(forget_card);

    if !mobile && state.system != "Android" {
        let clip_sys = if state.system == "Windows" {
            "Win+V"
        } else {
            "Klipper"
        };
        let clip_note = t.fmt1(
            "Clipboard history comes from the system ({}), not from here.",
            "剪贴板历史由系统提供（{}），这里没有。",
            "クリップボード履歴はシステム（{}）の機能で、ここにはありません。",
            clip_sys,
        );
        page = page.child(info_box(&clip_note, false));
    }

    page
}

// --- Page 4: Sync & backup ---

fn sync_page(state: &UiState, t: &Strs, compact: bool, mobile: bool) -> El {
    let status_detail = match state.sync_status {
        SyncStatus::Off => t
            .tr(
                "中文's learned words and your Japanese and English dictionaries, with your own server",
                "中文学到的词和你的日语、英语词典，通过你自己的服务器",
                "中文の学習した単語と日本語・英語の辞書を、自分のサーバーと",
            )
            .to_string(),
        SyncStatus::NotYet => t
            .tr("Not synced yet", "尚未同步", "まだ同期していません")
            .to_string(),
        SyncStatus::Syncing => t.tr("Syncing…", "正在同步…", "同期中…").to_string(),
        SyncStatus::Synced => t.fmt1("Last synced {}", "上次同步：{}", "前回の同期：{}", &state.sync_at),
        SyncStatus::Offline => t
            .tr(
                "Can't reach the server. Syncs once it can",
                "无法连接服务器，连上后会自动同步",
                "サーバーに接続できません。接続できたら同期します",
            )
            .to_string(),
        SyncStatus::LoginFailed => t
            .tr(
                "Wrong username or password",
                "用户名或密码错误",
                "ユーザー名またはパスワードが違います",
            )
            .to_string(),
    };

    let login_detail = if state.sync_user.is_empty() {
        t.tr("Not set", "未设置", "未設定").to_string()
    } else {
        format!("{} · {}", state.sync_user, state.sync_server)
    };

    let mut sync_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("sync-main-card")
        .w_full()
        .child(settings_row(
            t.tr(
                "Sync learned words and dictionaries",
                "同步学到的词和词典",
                "学習した単語と辞書を同期",
            ),
            Some(&status_detail),
            true,
            false,
            pixel_switch_touch(
                "sync-enabled-switch",
                t.tr(
                    "Sync learned words and dictionaries",
                    "同步学到的词和词典",
                    "学習した単語と辞書を同期",
                ),
                state.sync_on,
                false,
                mobile,
                true,
                false,
                |s| {
                    if s.sync_user.is_empty() {
                        s.sync_on = false;
                        s.open_sub(SubPage::SyncLogin);
                    } else {
                        let next = !s.sync_on;
                        s.sync_on = next;
                        s.emit(UiEvent::SyncToggled(next));
                    }
                },
            ),
        ))
        .child(card_divider(false))
        .child(nav_row(
            "sync-open-login",
            t.tr("Server and login", "服务器和登录", "サーバーとログイン"),
            &login_detail,
            true,
            false,
            |s| s.open_sub(SubPage::SyncLogin),
        ));

    if !state.sync_user.is_empty() {
        let mut conn_trailing = row().items_center().gap(10.0);
        if state.sync_check == SyncCheck::Connected || state.sync_check.failed() {
            conn_trailing =
                conn_trailing.child(status_mark(state.sync_check == SyncCheck::Connected, false));
        }
        conn_trailing = conn_trailing.child(pixel_button(
            ButtonOpts {
                key: "sync-refresh-status",
                label: t.tr("Refresh status", "刷新状态", "状態を更新"),
                compact: true,
                enabled: state.sync_check != SyncCheck::Checking,
                locale: state.locale,
                ..ButtonOpts::secondary(
                    "sync-refresh-status",
                    t.tr("Refresh status", "刷新状态", "状態を更新"),
                    state.locale,
                )
            },
            |s| s.emit(UiEvent::CheckConnection),
        ));
        let check_sub = t.sync_check_text(state.sync_check);
        let conn_row = if compact {
            col()
                .w_full()
                .gap(8.0)
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text(t.tr("Connection", "连接", "接続"))
                                .font(typo::body())
                                .color(palette::INK),
                        )
                        .child(
                            text(check_sub)
                                .font(typo::status())
                                .color(palette::MUTED)
                                .wrap(),
                        ),
                )
                .child(conn_trailing)
        } else {
            settings_row(
                t.tr("Connection", "连接", "接続"),
                Some(check_sub),
                true,
                false,
                conn_trailing,
            )
        };
        sync_card = sync_card
            .child(card_divider(false))
            .child(conn_row)
            .child(card_divider(false))
            .child(settings_row(
                t.tr(
                    "Delete learned words and dictionaries on the server",
                    "删除服务器上学到的词和词典",
                    "サーバー上の学習した単語と辞書を削除",
                ),
                Some(t.tr(
                    "The learned words and dictionaries on your devices stay",
                    "你设备上学到的词和词典会保留",
                    "各端末の学習した単語と辞書は残ります",
                )),
                true,
                false,
                pixel_button(
                    ButtonOpts {
                        key: "sync-delete-server",
                        label: t.tr("Delete…", "删除…", "削除…"),
                        danger: true,
                        compact: true,
                        locale: state.locale,
                        ..ButtonOpts::secondary(
                            "sync-delete-server",
                            t.tr("Delete…", "删除…", "削除…"),
                            state.locale,
                        )
                    },
                    |s| s.confirm = Some(ConfirmDialog::DeleteOnServer),
                ),
            ));
    }

    let backup_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("sync-backup-card")
        .w_full()
        .child(settings_row(
            t.tr("Export settings", "导出设置", "設定をエクスポート"),
            Some(t.tr(
                "Every setting and your own words, in one file",
                "所有设置和你自己的词，保存为一个文件",
                "すべての設定と自分の単語を 1 つのファイルに",
            )),
            true,
            false,
            pixel_button(
                ButtonOpts {
                    key: "backup-export-btn",
                    label: t.tr("Export…", "导出…", "エクスポート…"),
                    compact: true,
                    locale: state.locale,
                    ..ButtonOpts::secondary(
                        "backup-export-btn",
                        t.tr("Export…", "导出…", "エクスポート…"),
                        state.locale,
                    )
                },
                |s| s.emit(UiEvent::ExportSettings),
            ),
        ))
        .child(card_divider(false))
        .child(settings_row(
            t.tr("Import settings", "导入设置", "設定をインポート"),
            Some(t.tr(
                "Restore from an exported file",
                "从导出的文件恢复",
                "エクスポートしたファイルから復元",
            )),
            true,
            false,
            pixel_button(
                ButtonOpts {
                    key: "backup-import-btn",
                    label: t.tr("Import…", "导入…", "インポート…"),
                    compact: true,
                    locale: state.locale,
                    ..ButtonOpts::secondary(
                        "backup-import-btn",
                        t.tr("Import…", "导入…", "インポート…"),
                        state.locale,
                    )
                },
                |s| s.emit(UiEvent::ImportSettings),
            ),
        ));

    col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(section_tag(t.tr("Sync", "同步", "同期"), false))
        .child(sync_card)
        .child(section_tag(t.tr("Backup", "备份", "バックアップ"), false))
        .child(backup_card)
}

// --- SubPage: Server and login ---

fn submit_sync_login(s: &mut UiState) {
    let server = s.edit_login_server.text.clone();
    let user = s.edit_login_user.text.clone();
    let password = s.edit_login_password.expose_secret(|p| p.to_string());
    if server.trim().is_empty()
        || user.trim().is_empty()
        || password.is_empty()
        || s.login_check == SyncCheck::Checking
    {
        return;
    }
    if crate::model::normalize_sync_server(&server).is_none() {
        s.login_invalid = true;
        return;
    }
    s.login_invalid = false;
    if s.login_check.failed() {
        s.sync_check = s.login_check;
        s.edit_login_password = SecretInput::new("");
        s.sub = SubPage::None;
        s.emit(UiEvent::SaveLogin {
            server,
            user,
            password,
        });
    } else {
        s.emit(UiEvent::CheckLogin {
            server,
            user,
            password,
        });
    }
}

fn sync_login_page(state: &UiState, t: &Strs, mobile: bool) -> El {
    let pw_nonempty = state.edit_login_password.expose_secret(|p| !p.is_empty());
    let can_save = !state.edit_login_server.text.trim().is_empty()
        && !state.edit_login_user.text.trim().is_empty()
        && pw_nonempty
        && state.login_check != SyncCheck::Checking;
    let save_label = if state.login_check.failed() {
        t.tr("Save anyway", "仍然保存", "このまま保存")
    } else {
        t.tr("Save", "保存", "保存")
    };

    let mut card = pixel_frame(false, palette::SURFACE, 16.0, 12.0)
        .key("sync-login-card")
        .w_full()
        .child(text_field(
            "sync-login-server",
            t.tr("Server address", "服务器地址", "サーバーのアドレス"),
            "sync.example.com",
            true,
            false,
            &state.edit_login_server,
            |s| &mut s.edit_login_server,
        ));

    if state.login_invalid {
        card = card.child(
            text(t.tr(
                "An https:// address",
                "需要 https:// 地址",
                "https:// のアドレスを入力してください",
            ))
            .font(typo::status_bold())
            .color(palette::ERROR),
        );
    }

    card = card
        .child(text_field(
            "sync-login-user",
            t.tr("Username", "用户名", "ユーザー名"),
            "",
            true,
            false,
            &state.edit_login_user,
            |s| &mut s.edit_login_user,
        ))
        .child(secret_field_submit(
            "sync-login-password",
            t.tr("Password", "密码", "パスワード"),
            "",
            true,
            false,
            &state.edit_login_password,
            |s| &mut s.edit_login_password,
            |s, _| submit_sync_login(s),
        ));

    if state.login_check != SyncCheck::None {
        let mut status_row = row().w_full().items_center().gap(8.0);
        if state.login_check.failed() {
            status_row = status_row.child(status_mark(false, false));
        }
        status_row = status_row.child(
            text(t.sync_check_text(state.login_check))
                .font(typo::status())
                .color(if state.login_check.failed() {
                    palette::ERROR
                } else {
                    palette::MUTED
                })
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        );
        card = card.child(status_row);
    }

    card.child(
        row()
            .w_full()
            .pt(4.0)
            .items_center()
            .gap(10.0)
            .child(spacer())
            .child(pixel_button(
                ButtonOpts {
                    key: "sync-login-cancel",
                    label: t.tr("Cancel", "取消", "キャンセル"),
                    compact: true,
                    mobile,
                    locale: state.locale,
                    ..ButtonOpts::secondary(
                        "sync-login-cancel",
                        t.tr("Cancel", "取消", "キャンセル"),
                        state.locale,
                    )
                },
                |s| s.sub = SubPage::None,
            ))
            .child(pixel_button(
                ButtonOpts {
                    key: "sync-login-save",
                    label: save_label,
                    primary: true,
                    compact: true,
                    mobile,
                    enabled: can_save,
                    locale: state.locale,
                    ..ButtonOpts::primary("sync-login-save", save_label, state.locale)
                },
                submit_sync_login,
            )),
    )
}

// --- Page 5: About & Updates ---

fn render_note_spans(spans: &[NoteSpan]) -> El {
    let mut plain = String::new();
    let mut rune_spans = Vec::new();
    for sp in spans {
        let start = plain.len();
        plain.push_str(&sp.text);
        let end = plain.len();
        if sp.bold && end > start {
            rune_spans.push(Span::new(start, end).weight(700.0).color(palette::INK));
        }
    }
    if rune_spans.is_empty() {
        text(plain)
            .font(typo::status())
            .color(palette::MUTED)
            .wrap()
    } else {
        rich(plain, rune_spans)
            .font(typo::status())
            .color(palette::MUTED)
    }
}

fn about_page(state: &UiState, t: &Strs, compact: bool, mobile: bool) -> El {
    let bank = icons();
    let ver_line = t.fmt2(
        "Version {} · {}",
        "版本 {} · {}",
        "バージョン {} · {}",
        &state.version,
        &state.system,
    );

    let help_btn = pixel_button(
        ButtonOpts {
            key: "about-open-help",
            label: t.tr("Help and feedback", "帮助与反馈", "ヘルプとフィードバック"),
            compact: true,
            mobile,
            locale: state.locale,
            ..ButtonOpts::secondary(
                "about-open-help",
                t.tr("Help and feedback", "帮助与反馈", "ヘルプとフィードバック"),
                state.locale,
            )
        },
        |s| s.emit(UiEvent::OpenHelp),
    );

    let hero_info = row()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(14.0)
        .child(bank.mascot_view(56.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    heading_text(
                        t.tr("SebType Configurator", "SebType 设置", "SebType 設定"),
                        state.locale,
                        20.0,
                        false,
                    )
                    .color(palette::INK),
                )
                .child(text(ver_line).font(typo::status()).color(palette::MUTED)),
        );

    let hero_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("about-hero-card")
        .w_full()
        .child(if compact {
            col()
                .w_full()
                .gap(10.0)
                .child(hero_info)
                .child(row().w_full().child(help_btn))
        } else {
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .child(hero_info)
                .child(help_btn)
        });

    let st = state.update_status;
    let busy = matches!(
        st,
        UpdateStatus::Checking | UpdateStatus::Downloading | UpdateStatus::Installing
    );
    let offer = matches!(st, UpdateStatus::Available | UpdateStatus::Failed);

    let update_title = match st {
        UpdateStatus::None => t
            .tr("Not checked yet", "尚未检查", "まだ確認していません")
            .to_string(),
        UpdateStatus::Checking => t
            .tr("Checking…", "正在检查…", "確認しています…")
            .to_string(),
        UpdateStatus::UpToDate => t
            .tr(
                "SebType is up to date",
                "SebType 已是最新版本",
                "SebType は最新です",
            )
            .to_string(),
        UpdateStatus::Available => t.fmt1(
            "SebType {} is available",
            "SebType {} 可以更新了",
            "SebType {} にアップデートできます",
            &state.update_version,
        ),
        UpdateStatus::Offline => t
            .tr(
                "Can't reach GitHub",
                "无法连接 GitHub",
                "GitHub に接続できません",
            )
            .to_string(),
        UpdateStatus::Downloading => t.fmt1(
            "Downloading SebType {}…",
            "正在下载 SebType {}…",
            "SebType {} をダウンロードしています…",
            &state.update_version,
        ),
        UpdateStatus::Installing => t.fmt1(
            "Installing SebType {}…",
            "正在安装 SebType {}…",
            "SebType {} をインストールしています…",
            &state.update_version,
        ),
        UpdateStatus::Installed => t.fmt1(
            "SebType {} is installed. Reopen this window",
            "SebType {} 已安装，请重新打开本窗口",
            "SebType {} を導入済み。画面を開き直してください",
            &state.update_version,
        ),
        UpdateStatus::Failed => t
            .tr(
                "The update didn't install",
                "更新未能安装",
                "アップデートをインストールできませんでした",
            )
            .to_string(),
    };

    let update_detail = match st {
        UpdateStatus::UpToDate => t.fmt1(
            "Last checked {}",
            "上次检查：{}",
            "前回の確認：{}",
            &state.update_checked,
        ),
        UpdateStatus::Available => t.fmt1(
            "You have {}. Installing it needs an administrator's approval",
            "当前版本 {}。安装需要管理员授权",
            "現在は {}。インストールには管理者の承認が必要",
            &state.update_installed,
        ),
        UpdateStatus::Downloading => state.update_progress_text.clone(),
        UpdateStatus::Installing => {
            if state.update_awaiting_uac {
                t.tr(
                    "Waiting for administrator approval — check the taskbar",
                    "等待管理员授权 — 请查看任务栏",
                    "管理者の承認を待っています — タスクバーを確認してください",
                )
                .to_string()
            } else {
                String::new()
            }
        }
        UpdateStatus::Installed => t
            .tr(
                "Log out and in, or turn Virtual Keyboard off and on, to use it",
                "重新登录或关闭再打开虚拟键盘后生效",
                "再ログインか仮想キーボードのオフ・オンで有効",
            )
            .to_string(),
        UpdateStatus::Offline | UpdateStatus::Failed => state.update_error.clone(),
        _ => String::new(),
    };

    let show_actions = !busy && st != UpdateStatus::Installed;
    let mut actions = row().items_center().gap(8.0);
    if show_actions && offer {
        actions = actions.child(pixel_button(
            ButtonOpts {
                key: "about-check-updates",
                label: t.tr("Check now", "立即检查", "今すぐ確認"),
                compact: true,
                mobile,
                locale: state.locale,
                ..ButtonOpts::secondary(
                    "about-check-updates",
                    t.tr("Check now", "立即检查", "今すぐ確認"),
                    state.locale,
                )
            },
            |s| s.emit(UiEvent::CheckUpdates),
        ));
    }
    if show_actions {
        let primary_label = match st {
            UpdateStatus::Available => t.tr("Update…", "更新…", "アップデート…"),
            UpdateStatus::Failed => t.tr("Try again", "重试", "もう一度"),
            _ => t.tr("Check now", "立即检查", "今すぐ確認"),
        };
        actions = actions.child(pixel_button(
            ButtonOpts {
                key: "about-primary-update",
                label: primary_label,
                primary: st == UpdateStatus::Available,
                compact: true,
                mobile,
                locale: state.locale,
                ..ButtonOpts::secondary("about-primary-update", primary_label, state.locale)
            },
            move |s| {
                if offer {
                    s.emit(UiEvent::InstallUpdate);
                } else {
                    s.emit(UiEvent::CheckUpdates);
                }
            },
        ));
    }

    let update_header = if compact {
        let mut c = col().w_full().gap(8.0).child(
            col()
                .gap(2.0)
                .child(
                    text(&update_title)
                        .font(typo::body())
                        .color(palette::INK)
                        .wrap(),
                )
                .child(
                    text(&update_detail)
                        .font(typo::status())
                        .color(palette::MUTED)
                        .wrap(),
                ),
        );
        if show_actions {
            c = c.child(actions);
        }
        c
    } else {
        settings_row(
            &update_title,
            if update_detail.is_empty() {
                None
            } else {
                Some(&update_detail)
            },
            true,
            false,
            if show_actions {
                actions
            } else {
                el().size(0.0, 0.0)
            },
        )
    };

    // Keep Updates status/actions AND auto-check toggle cleanly together at the top, matching
    // SebChat v0.10.2 so controls are never buried below the infinite-scroll release changelog.
    let mut updates_card = pixel_frame(false, palette::SURFACE, 14.0, 10.0)
        .key("about-updates-card")
        .w_full()
        .child(update_header);

    if st == UpdateStatus::Downloading {
        updates_card = updates_card.child(progress_bar_flex(state.update_progress, 18.0, false));
    }

    updates_card = updates_card.child(card_divider(false)).child(settings_row(
        t.tr(
            "Check for updates automatically",
            "自动检查更新",
            "アップデートを自動で確認",
        ),
        Some(t.tr(
            "Once a day, from SebType's releases on GitHub",
            "每天一次，查看 GitHub 上 SebType 的新版本",
            "1 日 1 回、GitHub の SebType のリリースを確認します",
        )),
        true,
        false,
        pixel_switch_touch(
            "about-auto-update-switch",
            t.tr(
                "Check for updates automatically",
                "自动检查更新",
                "アップデートを自動で確認",
            ),
            state.update_auto,
            false,
            mobile,
            true,
            false,
            |s| {
                s.update_auto = !s.update_auto;
                s.emit(UiEvent::UpdateAutoChanged);
            },
        ),
    ));

    // Build SebChat-style multi-version infinite-scroll "What's new" changelog feed.
    // Merge any cached `update_notes` for a pending newer version ahead of paginated history.
    let mut feed_versions: Vec<(&str, &[NoteLine])> = Vec::new();
    if !state.update_notes.is_empty()
        && !state.update_version.is_empty()
        && !state
            .release_history
            .iter()
            .any(|e| e.version == state.update_version)
    {
        feed_versions.push((&state.update_version, &state.update_notes));
    }
    for entry in &state.release_history {
        if !entry.lines.is_empty() {
            feed_versions.push((&entry.version, &entry.lines));
        }
    }

    let mut page = col()
        .w_full()
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(hero_card)
        .child(section_tag(t.tr("Updates", "更新", "アップデート"), false))
        .child(updates_card);

    if !feed_versions.is_empty() || state.releases_loading {
        let mut notes_col = col().key("about-update-notes").w_full().gap(6.0).child(
            text(t.tr("What's new", "更新内容", "新機能・変更点"))
                .font(typo::card_title())
                .color(palette::INK),
        );

        for (ver_idx, (ver, lines)) in feed_versions.iter().enumerate() {
            let ver_label = if ver.starts_with('v') {
                (*ver).to_string()
            } else {
                format!("v{ver}")
            };
            let mut pill_row =
                row()
                    .w_full()
                    .child(tag_pill(&ver_label, palette::PINK, palette::ACCENT, false));
            if ver_idx > 0 {
                pill_row = pill_row.pt(8.0);
            }
            notes_col = notes_col.child(pill_row);

            for line in *lines {
                match line {
                    NoteLine::Heading(h) => {
                        notes_col = notes_col.child(
                            text(h)
                                .font(typo::status_bold())
                                .color(palette::INK)
                                .wrap()
                                .pt(4.0),
                        );
                    }
                    NoteLine::Bullet(spans) => {
                        notes_col = notes_col.child(
                            row()
                                .w_full()
                                .gap(8.0)
                                .child(el().size(4.0, 4.0).mt(6.0).fill(palette::KEY))
                                .child(render_note_spans(spans).grow(1.0).shrink().min_w(0.0)),
                        );
                    }
                    NoteLine::Text(spans) => {
                        notes_col = notes_col.child(render_note_spans(spans));
                    }
                }
            }
        }

        if state.releases_loading {
            notes_col = notes_col.child(
                text(t.tr(
                    "Loading older releases…",
                    "正在加载更早的版本…",
                    "過去のリリースを読み込んでいます…",
                ))
                .font(typo::status())
                .color(palette::MUTED)
                .pt(8.0),
            );
        } else if state.releases_has_more {
            let load_more_label = t.tr("Load more", "加载更多", "もっと読み込む");
            notes_col = notes_col.child(row().w_full().pt(8.0).child(pixel_button(
                ButtonOpts {
                    key: "about-load-more-releases",
                    label: load_more_label,
                    compact: true,
                    mobile,
                    locale: state.locale,
                    ..ButtonOpts::secondary(
                        "about-load-more-releases",
                        load_more_label,
                        state.locale,
                    )
                },
                |s| {
                    if !s.releases_loading && s.releases_has_more {
                        s.releases_loading = true;
                        s.emit(UiEvent::LoadMoreReleases);
                    }
                },
            )));
        }

        let changelog_card = pixel_frame(false, palette::SURFACE, 16.0, 10.0)
            .key("about-changelog-card")
            .w_full()
            .child(notes_col);
        page = page.child(changelog_card);
    }

    page
}

// --- Modal confirmation dialog ---

fn confirm_modal(dialog: &ConfirmDialog, locale: Locale) -> El {
    let t = Strs::new(locale);
    let (title, body, confirm_label) = match dialog {
        ConfirmDialog::Forget(lang) => match lang.as_str() {
            "zh" => (
                t.tr(
                    "Forget the words 中文（拼音） learned?",
                    "忘记中文（拼音） 已学的词？",
                    "中文（拼音） が学習した単語を消去しますか？",
                ),
                t.tr(
                    "The words and order 中文（拼音） learned are deleted for good. Your own words stay.",
                    "中文（拼音） 学到的词和顺序会被删除，无法恢复。你自己的词保留。",
                    "中文（拼音） が学習した単語と順番は削除され、元に戻せません。自分で追加した単語は残ります。",
                ),
                t.tr("Forget", "忘记", "消去"),
            ),
            "wb" => (
                t.tr(
                    "Forget the words 中文（五笔） learned?",
                    "忘记中文（五笔） 已学的词？",
                    "中文（五笔） が学習した単語を消去しますか？",
                ),
                t.tr(
                    "The words and order 中文（五笔） learned are deleted for good. Your own words stay.",
                    "中文（五笔） 学到的词和顺序会被删除，无法恢复。你自己的词保留。",
                    "中文（五笔） が学習した単語と順番は削除され、元に戻せません。自分で追加した単語は残ります。",
                ),
                t.tr("Forget", "忘记", "消去"),
            ),
            _ => (
                t.tr(
                    "Forget 日本語's typing history?",
                    "忘记日本語的输入历史？",
                    "日本語の入力履歴を消去しますか？",
                ),
                t.tr(
                    "The words and order 日本語 learned are deleted for good. Your own words stay.",
                    "日本語学到的词和顺序会被删除，无法恢复。你自己的词保留。",
                    "日本語が学習した単語と順番は削除され、元に戻せません。自分で追加した単語は残ります。",
                ),
                t.tr("Forget", "忘记", "消去"),
            ),
        },
        ConfirmDialog::DeleteOnServer => (
            t.tr(
                "Delete learned words and dictionaries on the server",
                "删除服务器上学到的词和词典",
                "サーバー上の学習した単語と辞書を削除",
            ),
            t.tr(
                "Deletes the learned words and dictionaries of all your devices from the server and turns sync off. The learned words and dictionaries on this PC and your other devices stay. Turning sync on again uploads this PC's learned words and dictionaries.",
                "将从服务器删除你所有设备学到的词和词典，并关闭同步。这台电脑和其他设备上学到的词和词典会保留。再次打开同步时会上传这台电脑学到的词和词典。",
                "すべての端末の学習した単語と辞書をサーバーから削除し、同期をオフにします。この PC と他の端末の学習した単語と辞書は残ります。同期をもう一度オンにすると、この PC の学習した単語と辞書をアップロードします。",
            ),
            t.tr("Delete", "删除", "削除"),
        ),
    };

    let dialog_clone = dialog.clone();
    let card = pixel_frame(false, palette::SURFACE, 18.0, 12.0)
        .key("confirm-modal-card")
        .w(420.0)
        .max_w(420.0)
        .child(
            heading_text(title, locale, 19.0, false)
                .color(palette::INK)
                .wrap(),
        )
        .child(text(body).font(typo::body()).color(palette::INK).wrap())
        .child(
            row()
                .w_full()
                .pt(4.0)
                .items_center()
                .gap(10.0)
                .child(spacer())
                .child(pixel_button(
                    ButtonOpts {
                        key: "confirm-modal-cancel",
                        label: t.tr("Cancel", "取消", "キャンセル"),
                        compact: true,
                        locale,
                        ..ButtonOpts::secondary(
                            "confirm-modal-cancel",
                            t.tr("Cancel", "取消", "キャンセル"),
                            locale,
                        )
                    },
                    |s| s.confirm = None,
                ))
                .child(pixel_button(
                    ButtonOpts {
                        key: "confirm-modal-confirm",
                        label: confirm_label,
                        danger: true,
                        compact: true,
                        locale,
                        ..ButtonOpts::secondary("confirm-modal-confirm", confirm_label, locale)
                    },
                    move |s| {
                        s.confirm = None;
                        match &dialog_clone {
                            ConfirmDialog::Forget(lang) => s.emit(UiEvent::Forget(lang.clone())),
                            ConfirmDialog::DeleteOnServer => s.emit(UiEvent::DeleteOnServer),
                        }
                    },
                )),
        );

    el().key("confirm-modal-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(palette::SCRIM)
        .hit()
        .center()
        .padding(16.0)
        .animated_changes()
        .transition(motion::inline_reveal(-8.0))
        .transition_motion(motion::SNAP, Anim::INSTANT)
        .child(card.mount_whole().instant_changes())
}
