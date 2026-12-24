// SebType core: a language that isn't ready to take keys (#275), as the tray and the popup by the
// caret say it. Apache-2.0, SebType.

use crate::types::Lang;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Readiness {
    #[default]
    Ready,
    /// Engine deploying, saving, or loading.
    Preparing,
    /// Engine didn't load, or server doesn't answer.
    Unavailable,
}

/// The tray icon: the language's key in grey, with "…" (`-wait`) or "!" (`-off`).
pub fn not_ready_icon(lang: Lang, r: Readiness) -> String {
    let prefix = match lang {
        Lang::Japanese => "hira",
        Lang::Wubi => "wb",
        Lang::Chinese | Lang::English => "zh",
    };
    let suffix = if r == Readiness::Preparing {
        "-wait"
    } else {
        "-off"
    };
    format!("{prefix}{suffix}")
}

/// The tray icon for `lang` when not ready, using `py`/`wb` when both Pinyin and Wubi are enabled
/// and `zh` when only one Chinese input method is enabled.
pub fn not_ready_icon_for(lang: Lang, r: Readiness, both_chinese: bool) -> String {
    let prefix = match lang {
        Lang::Japanese => "hira",
        Lang::Wubi => {
            if both_chinese {
                "wb"
            } else {
                "zh"
            }
        }
        Lang::Chinese => {
            if both_chinese {
                "py"
            } else {
                "zh"
            }
        }
        Lang::English => "zh",
    };
    let suffix = if r == Readiness::Preparing {
        "-wait"
    } else {
        "-off"
    };
    format!("{prefix}{suffix}")
}

/// The popup at the first key typed meanwhile, in the system's language: the key goes in as typed.
pub fn not_ready_notice(lang: Lang, r: Readiness, ui: Lang) -> String {
    let name = match lang {
        Lang::Japanese => "日本語",
        Lang::Wubi => "中文 (五笔)",
        Lang::Chinese | Lang::English => "中文 (拼音)",
    };
    let preparing = r == Readiness::Preparing;
    match ui {
        Lang::Chinese | Lang::Wubi => format!(
            "{name}{}",
            if preparing {
                "准备中…先按英文字母输入"
            } else {
                "暂不可用 · 按英文字母输入"
            }
        ),
        Lang::Japanese => format!(
            "{name}{}",
            if preparing {
                "を準備中…英字のまま入力します"
            } else {
                "は使えません・英字のまま入力します"
            }
        ),
        Lang::English => format!(
            "{name}{}",
            if preparing {
                " is getting ready: letters go in as typed"
            } else {
                " isn't available: letters go in as typed"
            }
        ),
    }
}
