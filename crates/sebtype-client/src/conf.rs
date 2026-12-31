//! sebtype.conf, SebType's own settings (core/: Settings), shared with the input method (Linux) and the
//! text service (Windows): INI sections, each written whole, the others kept.

use crate::{
    rime::{Chinese, FUZZY, FUZZY_NAMES},
    Candidates,
};

/// A key of `section`.
pub fn value<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let header = format!("[{section}]");
    text.lines()
        .skip_while(|l| l.trim() != header)
        .skip(1)
        .take_while(|l| !l.trim_start().starts_with('['))
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
}

/// Extracts the raw (untrimmed, last-wins) string value of `[section] key=...` from INI text,
/// or `None` if absent. Preserves an explicit empty value (`Key=` -> `Some("")`).
pub fn raw_value<'a>(ini: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut current = "";
    let mut found = None;
    for raw in ini.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            current = sec;
        } else if current == section {
            if let Some(rest) = line.strip_prefix(key).and_then(|s| s.strip_prefix('=')) {
                found = Some(rest);
            }
        }
    }
    found
}

/// `text` with `section` holding `lines` (each ending in a newline) at the end, or gone when they are empty.
pub fn set_section(text: &str, section: &str, lines: &str) -> String {
    let header = format!("[{section}]");
    let mut out: Vec<&str> = Vec::new();
    let mut inside = false;
    for l in text.lines() {
        if l.trim_start().starts_with('[') {
            inside = l.trim() == header;
        }
        if !inside {
            out.push(l);
        }
    }
    let rest = out.join("\n");
    let rest = rest.trim();
    let section = if lines.is_empty() {
        String::new()
    } else {
        format!("{header}\n{lines}")
    };
    match (rest.is_empty(), section.is_empty()) {
        (true, _) => section,
        (false, true) => format!("{rest}\n"),
        (false, false) => format!("{rest}\n{section}"),
    }
}

/// Updates, inserts, or removes a single `key` inside `section`, keeping all other keys in that section
/// and all other sections intact. Removes `section` if no keys remain in it.
pub fn set_key(text: &str, section: &str, key: &str, val: Option<&str>) -> String {
    let header = format!("[{section}]");
    let mut kept: Vec<String> = Vec::new();
    let mut inside = false;
    let mut replaced = false;
    for l in text.lines() {
        if l.trim_start().starts_with('[') {
            inside = l.trim() == header;
            continue;
        }
        if !inside {
            continue;
        }
        let is_target = l
            .strip_prefix(key)
            .is_some_and(|rest| rest.starts_with('='));
        if is_target {
            if !replaced {
                if let Some(v) = val {
                    kept.push(format!("{key}={v}"));
                }
                replaced = true;
            }
        } else if !l.trim().is_empty() {
            kept.push(l.to_string());
        }
    }
    if !replaced {
        if let Some(v) = val {
            kept.push(format!("{key}={v}"));
        }
    }
    let lines = if kept.is_empty() {
        String::new()
    } else {
        format!("{}\n", kept.join("\n"))
    };
    set_section(text, section, &lines)
}

/// Learning from typing, in every language. Off, the engines still use what they learned and learn
/// nothing new, as in a private field (#374).
pub fn learning(text: &str) -> bool {
    value(text, "Learning", "On") != Some("false")
}
pub fn set_learning(text: &str, on: bool) -> String {
    set_section(text, "Learning", if on { "" } else { "On=false\n" })
}

/// Whether `text` explicitly contains a `[Chinese]` section.
pub fn has_chinese_section(text: &str) -> bool {
    text.lines().any(|l| l.trim() == "[Chinese]")
}

/// Whether `text` explicitly contains `[Candidates] PageSize`.
pub fn has_page_size(text: &str) -> bool {
    value(text, "Candidates", "PageSize").is_some()
}

/// Whether `text` explicitly contains `[Candidates] Picnic`.
pub fn has_candidates_picnic(text: &str) -> bool {
    value(text, "Candidates", "Picnic").is_some()
}

/// Reads candidate-window visual settings from `[Candidates]` in `sebtype.conf`.
/// `default_vertical`, `default_picnic`, and `default_font_size` capture platform defaults
/// (Linux: horizontal + Picnic + 14 pt; Windows: vertical + system + 12 pt until chosen).
pub fn candidates_with_default_font(
    text: &str,
    default_vertical: bool,
    default_picnic: bool,
    default_font_size: i32,
) -> Candidates {
    let get = |key| value(text, "Candidates", key);
    let bool_val = |v: &str| v == "1" || v.eq_ignore_ascii_case("true");
    Candidates {
        vertical: get("Vertical").map_or(default_vertical, bool_val),
        font_size: get("FontSize")
            .and_then(|v| v.parse::<i32>().ok())
            .map(|n| n.clamp(8, 72))
            .unwrap_or(default_font_size.clamp(8, 72)),
        picnic: get("Picnic").map_or(default_picnic, bool_val),
        pinyin_row: get("PinyinRow").is_none_or(bool_val),
    }
}

/// Reads candidate-window visual settings from `[Candidates]` in `sebtype.conf` with the 14 pt
/// default font size (Linux).
pub fn candidates(text: &str, default_vertical: bool, default_picnic: bool) -> Candidates {
    candidates_with_default_font(text, default_vertical, default_picnic, 14)
}

/// Writes the candidate-window visual keys (`Vertical`, `FontSize`, `Picnic`, `PinyinRow`) into
/// `[Candidates]`, preserving `[Candidates] PageSize` and every other section.
pub fn set_candidates(text: &str, c: &Candidates) -> String {
    let vertical = (c.vertical as u8).to_string();
    let font_size = c.font_size.clamp(8, 72).to_string();
    let picnic = (c.picnic as u8).to_string();
    let pinyin_row = (c.pinyin_row as u8).to_string();
    let s = set_key(text, "Candidates", "Vertical", Some(&vertical));
    let s = set_key(&s, "Candidates", "FontSize", Some(&font_size));
    let s = set_key(&s, "Candidates", "Picnic", Some(&picnic));
    set_key(&s, "Candidates", "PinyinRow", Some(&pinyin_row))
}

/// Whether `text` explicitly contains a `[Japanese]` section.
pub fn has_japanese_section(text: &str) -> bool {
    text.lines().any(|l| l.trim() == "[Japanese]")
}

/// Reads Japanese settings from `[Japanese]` (matching `core/src/core.cpp`).
pub fn japanese(text: &str) -> crate::mozc::Japanese {
    crate::mozc::Japanese {
        half_width_space: value(text, "Japanese", "HalfWidthSpace") == Some("true"),
    }
}

/// Writes Japanese settings into `[Japanese]` in place (omitting default `HalfWidthSpace=false`,
/// while preserving any unrecognized keys in `[Japanese]`).
pub fn set_japanese(text: &str, j: &crate::mozc::Japanese) -> String {
    set_key(
        text,
        "Japanese",
        "HalfWidthSpace",
        j.half_width_space.then_some("true"),
    )
}

/// Whether `text` carries a legacy pre-#918 `[Chinese] Scheme=wubi86` setting.
pub fn is_legacy_wubi(text: &str) -> bool {
    value(text, "Chinese", "Scheme").is_some_and(|v| v.trim().eq_ignore_ascii_case("wubi86"))
}

/// Removes any legacy `[Chinese] Scheme=...` key so re-enabling Pinyin can never re-trigger
/// read-side `zh -> wb` migration.
pub fn strip_legacy_scheme(text: &str) -> String {
    set_key(text, "Chinese", "Scheme", None)
}

/// Migrates a Linux `sebtype.conf` that carries a legacy `[Chinese] Scheme=...` key:
/// when `Scheme=wubi86`, replaces `zh` with `wb` in `[Languages] Order` (defaulting to `en,zh,ja`
/// when absent, unless `wb` is already listed), then strips `[Chinese] Scheme`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn migrate_legacy_wubi_conf(text: &str) -> String {
    if value(text, "Chinese", "Scheme").is_none() {
        return text.to_string();
    }
    let mut out = text.to_string();
    if is_legacy_wubi(&out) {
        let order = value(&out, "Languages", "Order").unwrap_or("en,zh,ja");
        let mut ids: Vec<&str> = Vec::new();
        for id in order
            .split(',')
            .map(str::trim)
            .filter(|id| matches!(*id, "en" | "zh" | "wb" | "ja"))
        {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if !ids.contains(&"wb") {
            if let Some(pos) = ids.iter().position(|&id| id == "zh") {
                ids[pos] = "wb";
            }
        }
        let line = format!("Order={}\n", ids.join(","));
        out = set_section(&out, "Languages", &line);
    }
    strip_legacy_scheme(&out)
}

/// Reads Chinese settings from `[Chinese]`, `[Wubi]`, and `[Candidates] PageSize` (shared by Pinyin and Wubi).
pub fn chinese(text: &str) -> Chinese {
    let mut c = Chinese::default();
    if let Some(v) = value(text, "Chinese", "Traditional") {
        c.traditional = v == "true";
    }
    if let Some(v) = value(text, "Chinese", "FullWidthPunctuation") {
        c.full_width_punctuation = v == "true";
    }
    if let Some(v) = value(text, "Chinese", "Emoji") {
        c.emoji = v == "true";
    }
    if let Some(v) = value(text, "Chinese", "Fuzzy") {
        let mut flags = vec![false; FUZZY.len()];
        for tok in v.split(',') {
            let tok = tok.trim().to_ascii_lowercase();
            if let Some(idx) = FUZZY_NAMES.iter().position(|&n| n == tok) {
                flags[idx] = true;
            }
        }
        c.fuzzy = flags;
    }
    if let Some(v) = value(text, "Candidates", "PageSize") {
        if let Ok(n) = v.parse::<i32>() {
            if (1..=128).contains(&n) {
                c.page_size = n;
            }
        }
    }
    if let Some(v) = value(text, "Wubi", "PinyinFallback") {
        c.wubi_pinyin_fallback = v == "true";
    }
    if let Some(v) = value(text, "Wubi", "DynamicFreq") {
        c.wubi_dynamic_freq = v == "true";
    }
    c
}

/// Writes Chinese settings into `[Chinese]` in place (omitting defaults, stripping any legacy
/// `Scheme=...` line so re-enabling Pinyin never re-triggers Wubi migration, and preserving any
/// unrecognized keys in `[Chinese]`), Wubi mode flags into `[Wubi]` (omitting defaults and
/// preserving unrecognized keys), and `[Candidates] PageSize` (omitted when 6), preserving
/// other keys in `[Candidates]`.
pub fn set_chinese(text: &str, c: &Chinese) -> String {
    let fuzzy: Vec<&str> = FUZZY_NAMES
        .iter()
        .enumerate()
        .filter(|(i, _)| c.fuzzy.get(*i) == Some(&true))
        .map(|(_, &name)| name)
        .collect();
    let fuzzy_val = (!fuzzy.is_empty()).then(|| fuzzy.join(","));
    let out = set_key(
        text,
        "Chinese",
        "Traditional",
        c.traditional.then_some("true"),
    );
    let out = set_key(
        &out,
        "Chinese",
        "FullWidthPunctuation",
        (!c.full_width_punctuation).then_some("false"),
    );
    let out = set_key(&out, "Chinese", "Emoji", (!c.emoji).then_some("false"));
    let out = set_key(&out, "Chinese", "Fuzzy", fuzzy_val.as_deref());
    let out = strip_legacy_scheme(&out);
    let out = set_key(
        &out,
        "Wubi",
        "PinyinFallback",
        (!c.wubi_pinyin_fallback).then_some("false"),
    );
    let out = set_key(
        &out,
        "Wubi",
        "DynamicFreq",
        c.wubi_dynamic_freq.then_some("true"),
    );
    let page = (c.page_size != 6).then(|| c.page_size.to_string());
    set_key(&out, "Candidates", "PageSize", page.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_is_replaced_or_removed_and_the_rest_kept() {
        let old = "[Other]\nA=1\n[Candidates]\nVertical=1\nFontSize=14\n[Later]\nB=2\n";
        let new = set_section(old, "Candidates", "Vertical=0\nFontSize=16\n");
        assert_eq!(
            new,
            "[Other]\nA=1\n[Later]\nB=2\n[Candidates]\nVertical=0\nFontSize=16\n"
        );
        assert_eq!(value(&new, "Candidates", "FontSize"), Some("16"));
        assert_eq!(value(&new, "Candidates", "A"), None);
        assert_eq!(
            set_section(&new, "Candidates", "Vertical=0\nFontSize=16\n"),
            new
        );
        assert_eq!(
            set_section(&new, "Candidates", ""),
            "[Other]\nA=1\n[Later]\nB=2\n"
        );
        assert_eq!(
            set_section("", "Languages", "Order=zh\n"),
            "[Languages]\nOrder=zh\n"
        );
    }

    #[test]
    fn set_key_preserves_sibling_keys_and_drops_empty_section() {
        let s = "[Candidates]\nPinyinRow=0\nPageSize=8\n";
        let updated = set_key(s, "Candidates", "PageSize", None);
        assert_eq!(updated, "[Candidates]\nPinyinRow=0\n");
        let empty = set_key(&updated, "Candidates", "PinyinRow", None);
        assert_eq!(empty, "");
        let added = set_key(
            "[Languages]\nOrder=en,zh\n",
            "Candidates",
            "PageSize",
            Some("7"),
        );
        assert_eq!(
            added,
            "[Languages]\nOrder=en,zh\n[Candidates]\nPageSize=7\n"
        );
    }

    #[test]
    fn learning_off_is_the_cores_learning_section() {
        let langs = "[Languages]\nOrder=en,zh,ja\n";
        assert!(learning(langs));
        let off = set_learning(langs, false);
        // As core/src/core.cpp (Settings::serialize) writes and reads it.
        assert_eq!(off, "[Languages]\nOrder=en,zh,ja\n[Learning]\nOn=false\n");
        assert!(!learning(&off));
        assert_eq!(set_learning(&off, true), langs);
    }

    #[test]
    fn chinese_settings_round_trip_omit_defaults_and_strip_legacy_scheme() {
        let base = "[Languages]\nOrder=en,zh,ja\n[Candidates]\nPinyinRow=0\n";
        assert_eq!(chinese(base), Chinese::default());
        assert_eq!(set_chinese(base, &Chinese::default()), base);

        let mut c = Chinese {
            traditional: true,
            full_width_punctuation: false,
            emoji: false,
            page_size: 8,
            ..Chinese::default()
        };
        c.fuzzy[0] = true; // z_zh
        c.fuzzy[7] = true; // an_ang
        let saved = set_chinese(base, &c);
        assert!(saved.contains(
            "[Chinese]\nTraditional=true\nFullWidthPunctuation=false\nEmoji=false\nFuzzy=z_zh,an_ang\n"
        ));
        assert!(saved.contains("PinyinRow=0"));
        assert!(saved.contains("PageSize=8"));
        assert_eq!(chinese(&saved), c);

        // Saving over a legacy config containing Scheme=wubi86 strips Scheme= completely.
        let legacy = "[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=wubi86\nTraditional=true\n";
        assert!(is_legacy_wubi(legacy));
        let cleaned = set_chinese(legacy, &Chinese::default());
        assert!(!cleaned.contains("Scheme="));
        assert!(!is_legacy_wubi(&cleaned));
        assert_eq!(cleaned, "[Languages]\nOrder=en,zh,ja\n");

        // [Wubi] PinyinFallback and DynamicFreq round-trip cleanly and omit defaults.
        let wubi_custom = Chinese {
            wubi_pinyin_fallback: false,
            wubi_dynamic_freq: true,
            ..Chinese::default()
        };
        let saved_wubi = set_chinese(base, &wubi_custom);
        assert!(saved_wubi.contains("[Wubi]\nPinyinFallback=false\nDynamicFreq=true\n"));
        assert_eq!(chinese(&saved_wubi), wubi_custom);
        let reset_wubi = set_chinese(&saved_wubi, &Chinese::default());
        assert!(!reset_wubi.contains("[Wubi]"));
        assert_eq!(chinese(&reset_wubi), Chinese::default());

        // Preserves unrecognized sibling keys inside [Wubi].
        let with_extra = "[Wubi]\nCustomWubi=keep\nPinyinFallback=false\n";
        let cleared = set_chinese(with_extra, &Chinese::default());
        assert_eq!(value(&cleared, "Wubi", "CustomWubi"), Some("keep"));
        assert_eq!(value(&cleared, "Wubi", "PinyinFallback"), None);
        assert_eq!(value(&cleared, "Wubi", "DynamicFreq"), None);
    }

    #[test]
    fn migrate_legacy_wubi_conf_moves_zh_to_wb_and_strips_scheme() {
        let legacy = "[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=wubi86\nTraditional=true\n";
        let migrated = migrate_legacy_wubi_conf(legacy);
        assert_eq!(value(&migrated, "Languages", "Order"), Some("en,wb,ja"));
        assert_eq!(value(&migrated, "Chinese", "Scheme"), None);
        assert_eq!(value(&migrated, "Chinese", "Traditional"), Some("true"));
        assert!(!is_legacy_wubi(&migrated));

        // When [Languages] Order is absent, default order en,zh,ja becomes en,wb,ja.
        let no_order = "[Chinese]\nScheme=wubi86\n";
        let migrated_default = migrate_legacy_wubi_conf(no_order);
        assert_eq!(
            value(&migrated_default, "Languages", "Order"),
            Some("en,wb,ja")
        );
        assert_eq!(value(&migrated_default, "Chinese", "Scheme"), None);

        // When wb is already listed alongside zh, Order is preserved and Scheme= is still stripped.
        let both = "[Languages]\nOrder=en,zh,wb,ja\n[Chinese]\nScheme=wubi86\n";
        let migrated_both = migrate_legacy_wubi_conf(both);
        assert_eq!(
            value(&migrated_both, "Languages", "Order"),
            Some("en,zh,wb,ja")
        );
        assert_eq!(value(&migrated_both, "Chinese", "Scheme"), None);

        // Non-wubi Scheme=pinyin is simply stripped without altering Order.
        let pinyin = "[Languages]\nOrder=en,zh,ja\n[Chinese]\nScheme=pinyin\n";
        let migrated_py = migrate_legacy_wubi_conf(pinyin);
        assert_eq!(value(&migrated_py, "Languages", "Order"), Some("en,zh,ja"));
        assert_eq!(value(&migrated_py, "Chinese", "Scheme"), None);
    }

    #[test]
    fn set_chinese_preserves_unrecognized_keys_and_page_size_10() {
        let existing =
            "[Chinese]\nCustomFlag=keep\nScheme=wubi86\nTraditional=true\n[Candidates]\nPageSize=10\nVertical=1\n";
        let mut c = chinese(existing);
        assert_eq!(c.page_size, 10);
        assert!(c.traditional);

        // Saving Chinese settings preserves CustomFlag and PageSize=10 while stripping legacy Scheme=.
        c.emoji = false;
        let updated = set_chinese(existing, &c);
        assert_eq!(value(&updated, "Chinese", "CustomFlag"), Some("keep"));
        assert_eq!(value(&updated, "Chinese", "Scheme"), None);
        assert_eq!(value(&updated, "Chinese", "Emoji"), Some("false"));
        assert_eq!(value(&updated, "Candidates", "PageSize"), Some("10"));
        assert_eq!(value(&updated, "Candidates", "Vertical"), Some("1"));

        // Resetting all managed Chinese keys to defaults still keeps CustomFlag and PageSize=10.
        let reset = Chinese {
            page_size: 10,
            ..Chinese::default()
        };
        let after_reset = set_chinese(&updated, &reset);
        assert_eq!(value(&after_reset, "Chinese", "CustomFlag"), Some("keep"));
        assert_eq!(value(&after_reset, "Chinese", "Traditional"), None);
        assert_eq!(value(&after_reset, "Chinese", "Scheme"), None);
        assert_eq!(value(&after_reset, "Candidates", "PageSize"), Some("10"));
    }

    #[test]
    fn japanese_settings_round_trip_and_preserve_sibling_keys() {
        let base = "[Languages]\nOrder=en,zh,ja\n[Japanese]\nCustomFlag=keep\n";
        assert!(has_japanese_section(base));
        assert!(!japanese(base).half_width_space);

        let on = crate::mozc::Japanese {
            half_width_space: true,
        };
        let saved = set_japanese(base, &on);
        assert_eq!(value(&saved, "Japanese", "HalfWidthSpace"), Some("true"));
        assert_eq!(value(&saved, "Japanese", "CustomFlag"), Some("keep"));
        assert_eq!(japanese(&saved), on);

        let off = set_japanese(&saved, &crate::mozc::Japanese::default());
        assert_eq!(value(&off, "Japanese", "HalfWidthSpace"), None);
        assert_eq!(value(&off, "Japanese", "CustomFlag"), Some("keep"));
        assert!(!japanese(&off).half_width_space);

        let clean = set_japanese("[Languages]\nOrder=en,zh,ja\n", &on);
        assert_eq!(
            clean,
            "[Languages]\nOrder=en,zh,ja\n[Japanese]\nHalfWidthSpace=true\n"
        );
        assert_eq!(
            set_japanese(&clean, &crate::mozc::Japanese::default()),
            "[Languages]\nOrder=en,zh,ja\n"
        );
    }

    #[test]
    fn candidates_round_trip_and_preserve_page_size() {
        let base = "[Languages]\nOrder=en,zh,ja\n[Candidates]\nPageSize=8\n";
        assert!(!has_candidates_picnic(base));
        let linux_def = candidates(base, false, true);
        assert_eq!(
            linux_def,
            Candidates {
                vertical: false,
                font_size: 14,
                picnic: true,
                pinyin_row: true,
            }
        );
        let win_def = candidates_with_default_font(base, true, false, 12);
        assert_eq!(
            win_def,
            Candidates {
                vertical: true,
                font_size: 12,
                picnic: false,
                pinyin_row: true,
            }
        );
        let existing_win = "[Candidates]\nVertical=0\nFontSize=14\nPicnic=1\n";
        assert_eq!(
            candidates_with_default_font(existing_win, true, false, 12).font_size,
            14
        );
        let custom = Candidates {
            vertical: true,
            font_size: 16,
            picnic: false,
            pinyin_row: false,
        };
        let saved = set_candidates(base, &custom);
        assert!(has_candidates_picnic(&saved));
        assert_eq!(value(&saved, "Candidates", "PageSize"), Some("8"));
        assert_eq!(candidates(&saved, false, true), custom);
    }
}
