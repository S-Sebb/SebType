//! Tests for Windows tray menu building, Configurator path resolution (root and `x86\`),
//! and taskbar button mode text/tooltip formatting.

use std::collections::HashSet;

use sebtype_core::{Lang, MenuItem, MenuItemKind};
use sebtype_win_tip::tray_util::{
    build_english_tray_menu, build_lang_bar_menu, mode_label, parent_dir_of, resolve_chinese_icon,
    resolve_chinese_notice, resolve_install_exe_path, TrayMenuAction, MENU_ID_OPEN_CONFIGURATOR,
    MENU_ID_SWITCH_BASE, MENU_ID_SWITCH_CHINESE, MENU_ID_SWITCH_JAPANESE, MENU_ID_SWITCH_WUBI,
};

#[test]
fn mode_labels_all_states() {
    assert_eq!(mode_label(Lang::Chinese, "zh"), "中文 (拼音)");
    assert_eq!(mode_label(Lang::Chinese, "zh-a"), "中文 (拼音) (English)");
    assert_eq!(mode_label(Lang::Chinese, "zh-caps"), "中文 (拼音) (CAPS)");
    assert_eq!(mode_label(Lang::Chinese, "zh-wait"), "中文 (拼音) (…)");
    assert_eq!(mode_label(Lang::Chinese, "zh-off"), "中文 (拼音) (!)");
    assert_eq!(mode_label(Lang::Chinese, "py"), "中文 (拼音)");
    assert_eq!(mode_label(Lang::Chinese, "py-wait"), "中文 (拼音) (…)");
    assert_eq!(mode_label(Lang::Chinese, "py-off"), "中文 (拼音) (!)");

    assert_eq!(mode_label(Lang::Wubi, "wb"), "中文 (五笔)");
    assert_eq!(mode_label(Lang::Wubi, "wb-a"), "中文 (五笔) (English)");
    assert_eq!(mode_label(Lang::Wubi, "wb-caps"), "中文 (五笔) (CAPS)");
    assert_eq!(mode_label(Lang::Wubi, "wb-wait"), "中文 (五笔) (…)");
    assert_eq!(mode_label(Lang::Wubi, "wb-off"), "中文 (五笔) (!)");
    // Wubi-only user gets 中 ("zh") icon on taskbar, while tooltip still says 中文 (五笔).
    assert_eq!(mode_label(Lang::Wubi, "zh"), "中文 (五笔)");
    assert_eq!(mode_label(Lang::Wubi, "zh-wait"), "中文 (五笔) (…)");
    assert_eq!(mode_label(Lang::Wubi, "zh-off"), "中文 (五笔) (!)");

    assert_eq!(mode_label(Lang::Japanese, "hira"), "日本語");
    assert_eq!(mode_label(Lang::Japanese, "kata"), "カタカナ");
    assert_eq!(mode_label(Lang::Japanese, "ja-a"), "日本語 (English)");
    assert_eq!(mode_label(Lang::Japanese, "ja-caps"), "日本語 (CAPS)");
    assert_eq!(mode_label(Lang::Japanese, "hira-wait"), "日本語 (…)");
    assert_eq!(mode_label(Lang::Japanese, "hira-off"), "日本語 (!)");

    assert_eq!(mode_label(Lang::Chinese, ""), "中文 (拼音)");
    assert_eq!(mode_label(Lang::Wubi, ""), "中文 (五笔)");
    assert_eq!(mode_label(Lang::Japanese, ""), "日本語");
    assert_eq!(mode_label(Lang::Japanese, "en"), "日本語");
    assert_eq!(mode_label(Lang::Chinese, "en"), "中文 (拼音)");
    assert_eq!(mode_label(Lang::Wubi, "en"), "中文 (五笔)");
}

#[test]
fn resolve_chinese_icon_and_notice_dynamic_rules() {
    // Only one Chinese profile enabled -> always collapses to 中 ("zh" / "zh-wait" / "zh-off").
    for lang in [Lang::Chinese, Lang::Wubi] {
        assert_eq!(resolve_chinese_icon("zh", lang, false), "zh");
        assert_eq!(resolve_chinese_icon("py", lang, false), "zh");
        assert_eq!(resolve_chinese_icon("wb", lang, false), "zh");
        assert_eq!(resolve_chinese_icon("zh-wait", lang, false), "zh-wait");
        assert_eq!(resolve_chinese_icon("py-wait", lang, false), "zh-wait");
        assert_eq!(resolve_chinese_icon("wb-wait", lang, false), "zh-wait");
        assert_eq!(resolve_chinese_icon("zh-off", lang, false), "zh-off");
        assert_eq!(resolve_chinese_icon("py-off", lang, false), "zh-off");
        assert_eq!(resolve_chinese_icon("wb-off", lang, false), "zh-off");
        assert_eq!(resolve_chinese_icon("zh-a", lang, false), "zh-a");
        assert_eq!(resolve_chinese_icon("wb-a", lang, false), "wb-a");
        assert_eq!(resolve_chinese_icon("zh-caps", lang, false), "zh-caps");
        assert_eq!(resolve_chinese_icon("wb-caps", lang, false), "wb-caps");

        assert_eq!(resolve_chinese_notice("中", lang, false), "中");
        assert_eq!(resolve_chinese_notice("拼", lang, false), "中");
        assert_eq!(resolve_chinese_notice("五", lang, false), "中");
        assert_eq!(resolve_chinese_notice("abc", lang, false), "abc");
    }

    // Both Pinyin and Wubi enabled -> Pinyin uses py ("拼"), Wubi uses wb ("五").
    assert_eq!(resolve_chinese_icon("zh", Lang::Chinese, true), "py");
    assert_eq!(resolve_chinese_icon("py", Lang::Chinese, true), "py");
    assert_eq!(
        resolve_chinese_icon("zh-wait", Lang::Chinese, true),
        "py-wait"
    );
    assert_eq!(
        resolve_chinese_icon("zh-off", Lang::Chinese, true),
        "py-off"
    );
    assert_eq!(resolve_chinese_icon("zh-a", Lang::Chinese, true), "zh-a");
    assert_eq!(
        resolve_chinese_icon("zh-caps", Lang::Chinese, true),
        "zh-caps"
    );
    assert_eq!(resolve_chinese_notice("中", Lang::Chinese, true), "拼");
    assert_eq!(resolve_chinese_notice("拼", Lang::Chinese, true), "拼");

    assert_eq!(resolve_chinese_icon("zh", Lang::Wubi, true), "wb");
    assert_eq!(resolve_chinese_icon("wb", Lang::Wubi, true), "wb");
    assert_eq!(resolve_chinese_icon("zh-wait", Lang::Wubi, true), "wb-wait");
    assert_eq!(resolve_chinese_icon("zh-off", Lang::Wubi, true), "wb-off");
    assert_eq!(resolve_chinese_icon("wb-a", Lang::Wubi, true), "wb-a");
    assert_eq!(resolve_chinese_icon("wb-caps", Lang::Wubi, true), "wb-caps");
    assert_eq!(resolve_chinese_notice("中", Lang::Wubi, true), "五");
    assert_eq!(resolve_chinese_notice("五", Lang::Wubi, true), "五");

    // Non-Chinese icons and notices pass through unchanged.
    assert_eq!(resolve_chinese_icon("hira", Lang::Japanese, true), "hira");
    assert_eq!(
        resolve_chinese_icon("hira-wait", Lang::Japanese, false),
        "hira-wait"
    );
    assert_eq!(resolve_chinese_notice("あ", Lang::Japanese, true), "あ");
    assert_eq!(resolve_chinese_notice("ABC", Lang::Wubi, true), "ABC");
}

#[test]
fn resolve_install_exe_path_root_x86_and_safety() {
    let installed: HashSet<&str> = [r"C:\Program Files\SebType\sebtype-configurator.exe"]
        .into_iter()
        .collect();
    let exists = |p: &str| installed.contains(p);

    assert_eq!(
        resolve_install_exe_path(
            r"C:\Program Files\SebType\sebtype.dll",
            "sebtype-configurator.exe",
            exists
        ),
        r"C:\Program Files\SebType\sebtype-configurator.exe"
    );
    assert_eq!(
        resolve_install_exe_path(
            r"C:\Program Files\SebType\sebtype-en.dll",
            "sebtype-configurator.exe",
            exists
        ),
        r"C:\Program Files\SebType\sebtype-configurator.exe"
    );
    assert_eq!(
        resolve_install_exe_path(
            r"C:\Program Files\SebType\x86\sebtype.dll",
            "sebtype-configurator.exe",
            exists
        ),
        r"C:\Program Files\SebType\sebtype-configurator.exe"
    );
    assert_eq!(
        resolve_install_exe_path(
            r"C:\Program Files\SebType\x86\sebtype-en.dll",
            "sebtype-configurator.exe",
            exists
        ),
        r"C:\Program Files\SebType\sebtype-configurator.exe"
    );

    // Regression: never escape an arbitrary non-x86 custom directory into an unrelated parent executable!
    let unrelated_parent: HashSet<&str> = [r"C:\Users\alice\sebtype-configurator.exe"]
        .into_iter()
        .collect();
    assert_eq!(
        resolve_install_exe_path(
            r"C:\Users\alice\custom\sebtype.dll",
            "sebtype-configurator.exe",
            |p| unrelated_parent.contains(p)
        ),
        r"C:\Users\alice\custom\sebtype-configurator.exe"
    );

    // Fallback when file does not exist yet: x86 (case-insensitive) resolves to parent dir.
    let none_exist = |_: &str| false;
    assert_eq!(
        resolve_install_exe_path(
            r"C:\Program Files\SebType\X86\sebtype-en.dll",
            "sebtype-configurator.exe",
            none_exist
        ),
        r"C:\Program Files\SebType\sebtype-configurator.exe"
    );
    assert_eq!(
        resolve_install_exe_path(
            r"C:\Custom\SebType\sebtype.dll",
            "sebtype-configurator.exe",
            none_exist
        ),
        r"C:\Custom\SebType\sebtype-configurator.exe"
    );

    // Side-by-side exe in x86\ takes precedence if present.
    let dev_dir: HashSet<&str> = [r"D:\build\x86\sebtype-configurator.exe"]
        .into_iter()
        .collect();
    assert_eq!(
        resolve_install_exe_path(
            r"D:\build\x86\sebtype.dll",
            "sebtype-configurator.exe",
            |p| dev_dir.contains(p)
        ),
        r"D:\build\x86\sebtype-configurator.exe"
    );

    // Forward slashes & empty inputs.
    assert_eq!(
        resolve_install_exe_path(
            "/opt/sebtype/x86/sebtype-en.dll",
            "sebtype-configurator.exe",
            none_exist
        ),
        "/opt/sebtype/sebtype-configurator.exe"
    );
    assert!(resolve_install_exe_path("", "sebtype-configurator.exe", none_exist).is_empty());
    assert!(
        resolve_install_exe_path(r"C:\Program Files\SebType\sebtype.dll", "", none_exist)
            .is_empty()
    );
    assert_eq!(
        parent_dir_of(r"C:\Program Files\SebType\sebtype-configurator.exe"),
        r"C:\Program Files\SebType"
    );
}

#[test]
fn build_lang_bar_menu_variants() {
    let core_menu = vec![
        MenuItem {
            kind: MenuItemKind::Language,
            label: "English".into(),
            icon: "en".into(),
            checked: false,
            lang: Lang::English,
        },
        MenuItem {
            kind: MenuItemKind::Language,
            label: "中文".into(),
            icon: "zh".into(),
            checked: true,
            lang: Lang::Chinese,
        },
        MenuItem {
            kind: MenuItemKind::Language,
            label: "日本語".into(),
            icon: "hira".into(),
            checked: false,
            lang: Lang::Japanese,
        },
        MenuItem::default(),
        MenuItem {
            kind: MenuItemKind::Switch,
            label: "简 → 繁\tCtrl+Shift+F".into(),
            icon: String::new(),
            checked: false,
            lang: Lang::Chinese,
        },
        MenuItem::default(),
    ];

    let entries = build_lang_bar_menu(&core_menu, true);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].action, TrayMenuAction::ServerSwitch);
    assert_eq!(entries[0].id, MENU_ID_SWITCH_BASE + 4);
    assert_eq!(entries[0].label, "简 → 繁\tCtrl+Shift+F");
    assert!(!entries[0].checked);
    assert_eq!(entries[1].action, TrayMenuAction::Separator);
    assert_eq!(entries[1].id, 0);
    assert_eq!(entries[2].action, TrayMenuAction::OpenConfigurator);
    assert_eq!(entries[2].id, MENU_ID_OPEN_CONFIGURATOR);
    assert_eq!(entries[2].label, "Open SebType Configurator");

    let elevated = build_lang_bar_menu(&core_menu, false);
    assert_eq!(elevated.len(), 1);
    assert_eq!(elevated[0].action, TrayMenuAction::ServerSwitch);
    assert_eq!(elevated[0].id, MENU_ID_SWITCH_BASE + 4);

    let ja_menu = vec![MenuItem {
        kind: MenuItemKind::Switch,
        label: "ア → あ\tAlt+`".into(),
        icon: String::new(),
        checked: true,
        lang: Lang::Japanese,
    }];
    let ja_entries = build_lang_bar_menu(&ja_menu, true);
    assert_eq!(ja_entries.len(), 3);
    assert_eq!(ja_entries[0].id, MENU_ID_SWITCH_BASE);
    assert!(ja_entries[0].checked);
    assert_eq!(ja_entries[0].label, "ア → あ\tAlt+`");
    assert_eq!(ja_entries[1].action, TrayMenuAction::Separator);
    assert_eq!(ja_entries[2].action, TrayMenuAction::OpenConfigurator);

    let empty = build_lang_bar_menu(&[], true);
    assert_eq!(empty.len(), 1);
    assert_eq!(empty[0].action, TrayMenuAction::OpenConfigurator);
    assert_eq!(empty[0].id, MENU_ID_OPEN_CONFIGURATOR);
    assert_eq!(empty[0].label, "Open SebType Configurator");

    assert!(build_lang_bar_menu(&[], false).is_empty());
}

#[test]
fn build_english_tray_menu_variants() {
    let all = build_english_tray_menu(true, true, true, true);
    assert_eq!(all.len(), 5);
    assert_eq!(all[0].action, TrayMenuAction::SwitchToChinese);
    assert_eq!(all[0].id, MENU_ID_SWITCH_CHINESE);
    assert_eq!(all[1].action, TrayMenuAction::SwitchToWubi);
    assert_eq!(all[1].id, MENU_ID_SWITCH_WUBI);
    assert_eq!(all[2].action, TrayMenuAction::SwitchToJapanese);
    assert_eq!(all[2].id, MENU_ID_SWITCH_JAPANESE);
    assert_eq!(all[3].action, TrayMenuAction::Separator);
    assert_eq!(all[3].id, 0);
    assert_eq!(all[4].action, TrayMenuAction::OpenConfigurator);
    assert_eq!(all[4].id, MENU_ID_OPEN_CONFIGURATOR);

    let both_elev = build_english_tray_menu(true, false, true, false);
    assert_eq!(both_elev.len(), 2);
    assert_eq!(both_elev[0].action, TrayMenuAction::SwitchToChinese);
    assert_eq!(both_elev[1].action, TrayMenuAction::SwitchToJapanese);

    let zh_only = build_english_tray_menu(true, false, false, true);
    assert_eq!(zh_only.len(), 3);
    assert_eq!(zh_only[0].action, TrayMenuAction::SwitchToChinese);
    assert_eq!(zh_only[1].action, TrayMenuAction::Separator);
    assert_eq!(zh_only[2].action, TrayMenuAction::OpenConfigurator);

    let wb_only = build_english_tray_menu(false, true, false, true);
    assert_eq!(wb_only.len(), 3);
    assert_eq!(wb_only[0].action, TrayMenuAction::SwitchToWubi);
    assert_eq!(wb_only[0].id, MENU_ID_SWITCH_WUBI);
    assert_eq!(wb_only[1].action, TrayMenuAction::Separator);
    assert_eq!(wb_only[2].action, TrayMenuAction::OpenConfigurator);

    let ja_only = build_english_tray_menu(false, false, true, true);
    assert_eq!(ja_only.len(), 3);
    assert_eq!(ja_only[0].action, TrayMenuAction::SwitchToJapanese);
    assert_eq!(ja_only[1].action, TrayMenuAction::Separator);
    assert_eq!(ja_only[2].action, TrayMenuAction::OpenConfigurator);

    let none = build_english_tray_menu(false, false, false, true);
    assert_eq!(none.len(), 1);
    assert_eq!(none[0].action, TrayMenuAction::OpenConfigurator);
    assert_eq!(none[0].id, MENU_ID_OPEN_CONFIGURATOR);

    assert!(build_english_tray_menu(false, false, false, false).is_empty());
}
