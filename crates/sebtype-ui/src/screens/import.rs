//! Android `ImportActivity` screen rendered in Rune (`FormFactor::Mobile`, `AppMode::Import`).
//!
//! Displays the detected file type (SebType settings backup, Rime word list / learned words,
//! Mozc dictionary, or English personal words) and lets the user confirm or cancel import.

use rune::{El, ScrollSpec, col, row, spacer, text};

use crate::i18n::Strs;
use crate::model::{ImportKind, UiEvent, UiState};
use crate::screens::ViewCtx;
use crate::theme::{metrics, palette, typo};
use crate::widgets::{
    ButtonOpts, cloth_surface, info_box, pixel_button, pixel_frame, screen_header,
};

pub fn view(state: &UiState, ctx: &ViewCtx) -> El {
    let t = Strs::new(state.locale);
    let mobile = ctx.layout.is_mobile();
    let title = if state.import.file_name.is_empty() {
        t.tr("Import", "导入", "インポート").to_string()
    } else {
        state.import.file_name.clone()
    };

    let header = screen_header("import-back", &title, state.locale, mobile, false, |s| {
        s.emit(UiEvent::ImportCancel)
    });

    let body = if state.import.loading {
        pixel_frame(false, palette::SURFACE, 16.0, 8.0)
            .key("import-loading-card")
            .w_full()
            .child(
                text(t.tr(
                    "Reading file…",
                    "正在读取文件…",
                    "ファイルを読み込んでいます…",
                ))
                .font(typo::body())
                .color(palette::INK),
            )
    } else if state.import.importing {
        pixel_frame(false, palette::SURFACE, 16.0, 8.0)
            .key("import-busy-card")
            .w_full()
            .child(
                text(t.tr("Importing…", "正在导入…", "インポート中…"))
                    .font(typo::body())
                    .color(palette::INK),
            )
    } else if let Some(kind) = state.import.kind {
        let (action_title, subtitle) = match kind {
            ImportKind::Backup => (
                t.tr(
                    "Import settings backup",
                    "导入设置备份",
                    "設定バックアップをインポート",
                )
                .to_string(),
                Some(
                    t.tr(
                        "Replaces this phone's settings, learned words and dictionaries",
                        "替换此手机上的设置、学到的词和词典",
                        "この端末の設定、学習した単語、辞書を置き換えます",
                    )
                    .to_string(),
                ),
            ),
            _ => {
                let lang_label = match state.import.language.as_str() {
                    "zh" => "中文（拼音）",
                    "ja" => "日本語",
                    "en" => "English",
                    other => other,
                };
                (
                    t.fmt1("Import into {}", "导入到 {}", "{} にインポート", lang_label),
                    match kind {
                        ImportKind::RimeWordList => Some(
                            t.tr(
                                "Adds Chinese words from this word list",
                                "导入此词表中的中文词语",
                                "この単語リストから中国語の単語を読み込みます",
                            )
                            .to_string(),
                        ),
                        ImportKind::RimeLearnedWords => Some(
                            t.tr(
                                "Merges learned Chinese words into SebType",
                                "将学到的中文词合并到 SebType",
                                "学習した中国語の単語を SebType に統合します",
                            )
                            .to_string(),
                        ),
                        ImportKind::MozcDictionary => Some(
                            t.tr(
                                "Adds this Japanese dictionary to SebType",
                                "将此日语词典添加到 SebType",
                                "この日本語辞書を SebType に追加します",
                            )
                            .to_string(),
                        ),
                        ImportKind::EnglishWords => Some(
                            t.tr(
                                "Adds English words to your personal dictionary",
                                "将英文词添加到你的个人词典",
                                "英語の単語をユーザー辞書に追加します",
                            )
                            .to_string(),
                        ),
                        ImportKind::Backup => None,
                    },
                )
            }
        };

        let mut card = pixel_frame(false, palette::SURFACE, 16.0, 12.0)
            .key("import-confirm-card")
            .w_full()
            .child(
                text(action_title)
                    .font(typo::card_title())
                    .color(palette::INK)
                    .wrap(),
            );
        if let Some(sub) = subtitle {
            card = card.child(text(sub).font(typo::status()).color(palette::MUTED).wrap());
        }
        card.child(
            row()
                .w_full()
                .pt(6.0)
                .items_center()
                .gap(10.0)
                .child(spacer())
                .child(pixel_button(
                    ButtonOpts {
                        key: "import-cancel-btn",
                        label: t.tr("Cancel", "取消", "キャンセル"),
                        compact: true,
                        mobile,
                        locale: state.locale,
                        ..ButtonOpts::secondary(
                            "import-cancel-btn",
                            t.tr("Cancel", "取消", "キャンセル"),
                            state.locale,
                        )
                    },
                    |s| s.emit(UiEvent::ImportCancel),
                ))
                .child(pixel_button(
                    ButtonOpts {
                        key: "import-confirm-btn",
                        label: t.tr("Import", "导入", "インポート"),
                        primary: true,
                        compact: true,
                        mobile,
                        locale: state.locale,
                        ..ButtonOpts::primary(
                            "import-confirm-btn",
                            t.tr("Import", "导入", "インポート"),
                            state.locale,
                        )
                    },
                    |s| {
                        s.import.importing = true;
                        s.emit(UiEvent::ImportConfirm);
                    },
                )),
        )
    } else {
        info_box(
            t.tr(
                "SebType can't read this file",
                "SebType 无法读取此文件",
                "SebType はこのファイルを読み込めません",
            ),
            false,
        )
        .key("import-unknown-box")
    };

    let main_col = col()
        .key("import-screen")
        .w_full()
        .h_full()
        .min_h(0.0)
        .pt(ctx.top_pad(12.0))
        .pb(ctx.bottom_pad(16.0))
        .pl(ctx.left_pad(14.0))
        .pr(ctx.right_pad(14.0))
        .gap(metrics::SETTINGS_SECTION_GAP)
        .child(header)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        );

    cloth_surface(false, main_col)
}
