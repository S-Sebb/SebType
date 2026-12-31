//! Settings backup JSON format and backward-compatible migration helpers (#72, #374, #447, #918).

use crate::{mozc, rime, Candidates};
use serde::{Deserialize, Serialize};

/// What Export settings writes and Import settings reads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Backup {
    pub sebtype_configurator: u32,
    pub languages: Vec<(String, bool)>,
    pub chinese: rime::Chinese,
    pub japanese: mozc::Japanese,
    pub candidates: Candidates,
    pub chinese_words: Vec<rime::Word>,
    pub japanese_words: Vec<mozc::Word>,
    /// The Privacy switch (#374). A backup from before it has it as `chinese.learn` and `japanese.learn`.
    pub learning: Option<bool>,
}

/// Canonical language IDs shown on the Languages page.
pub const CANONICAL_LANGS: [&str; 4] = ["en", "zh", "wb", "ja"];

/// Normalizes a non-empty backup language list so unknown/duplicate IDs are dropped and all four
/// canonical languages (`en`, `zh`, `wb`, `ja`) remain present (appending any missing one off).
pub fn normalize_backup_languages(languages: Vec<(String, bool)>) -> Vec<(String, bool)> {
    if languages.is_empty() {
        return languages;
    }
    let mut out: Vec<(String, bool)> = Vec::new();
    for (id, on) in languages {
        if CANONICAL_LANGS.contains(&id.as_str()) && !out.iter().any(|(e, _)| e == &id) {
            out.push((id, on));
        }
    }
    for id in CANONICAL_LANGS {
        if !out.iter().any(|(e, _)| e == id) {
            out.push((id.to_string(), false));
        }
    }
    out
}

/// A backup's settings, lifting `learning` from an older backup's engine settings and migrating
/// any legacy `chinese.scheme == "wubi86"` into `"wb"` in `languages` when `"wb"` is absent.
pub fn parse_backup(text: &str) -> serde_json::Result<Backup> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    let old = ["chinese", "japanese"]
        .iter()
        .find_map(|e| v[e]["learn"].as_bool());
    let legacy_wubi = v["chinese"]["scheme"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("wubi86"));
    let mut b: Backup = serde_json::from_value(v)?;
    b.learning = b.learning.or(old);
    if legacy_wubi && !b.languages.iter().any(|(id, _)| id == "wb") {
        for (id, _) in &mut b.languages {
            if id == "zh" {
                *id = "wb".into();
            }
        }
    }
    b.languages = normalize_backup_languages(b.languages);
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Learning goes in a backup and comes back (#374), from an older one's chinese.learn and japanese.learn too.
    #[test]
    fn a_backup_keeps_learning() {
        let parse = |text: &str| parse_backup(text).unwrap().learning;
        for on in [false, true] {
            let b = Backup {
                sebtype_configurator: 1,
                learning: Some(on),
                ..Default::default()
            };
            assert_eq!(parse(&serde_json::to_string(&b).unwrap()), Some(on));
        }
        let old = |learn| {
            format!(
                r#"{{"sebtype_configurator":1,"chinese":{{"traditional":true,"learn":{learn}}},"japanese":{{"half_width_space":true,"learn":{learn}}}}}"#
            )
        };
        let b = parse_backup(&old(false)).unwrap();
        assert_eq!(b.learning, Some(false));
        assert!(b.chinese.traditional && b.japanese.half_width_space);
        assert_eq!(parse(&old(true)), Some(true));
        // Japanese only (no Rime folder when it was made).
        let ja = r#"{"sebtype_configurator":1,"japanese":{"learn":false}}"#;
        assert_eq!(parse(ja), Some(false));
        assert_eq!(parse(r#"{"sebtype_configurator":1}"#), None);
    }

    /// 中文's pinyin row (#447) is on unless a backup turned it off, also in one from before it.
    #[test]
    fn a_backup_keeps_the_pinyin_row() {
        let row = |text: &str| parse_backup(text).unwrap().candidates.pinyin_row;
        assert!(row(
            r#"{"sebtype_configurator":1,"candidates":{"picnic":true}}"#
        ));
        assert!(row(r#"{"sebtype_configurator":1}"#));
        assert!(!row(
            r#"{"sebtype_configurator":1,"candidates":{"pinyin_row":false}}"#
        ));
    }

    #[test]
    fn a_legacy_backup_keeps_all_four_languages_and_migrates_wubi() {
        let legacy_pinyin = r#"{"sebtype_configurator":1,"languages":[["en",true],["zh",true],["ja",true]],"chinese":{"scheme":"pinyin","traditional":false}}"#;
        let b_pinyin = parse_backup(legacy_pinyin).unwrap();
        assert_eq!(
            b_pinyin.languages,
            vec![
                ("en".into(), true),
                ("zh".into(), true),
                ("ja".into(), true),
                ("wb".into(), false),
            ]
        );

        let legacy_wubi = r#"{"sebtype_configurator":1,"languages":[["en",true],["zh",true],["ja",true]],"chinese":{"scheme":"wubi86","traditional":true}}"#;
        let b_wubi = parse_backup(legacy_wubi).unwrap();
        assert!(b_wubi.chinese.traditional);
        assert_eq!(
            b_wubi.languages,
            vec![
                ("en".into(), true),
                ("wb".into(), true),
                ("ja".into(), true),
                ("zh".into(), false),
            ]
        );
        // Legacy backups without Wubi mode keys get safe defaults (hybrid on, dynamic freq off).
        assert!(b_wubi.chinese.wubi_pinyin_fallback);
        assert!(!b_wubi.chinese.wubi_dynamic_freq);

        // New backups round-trip non-default Wubi mode keys cleanly.
        let mut b = Backup {
            sebtype_configurator: 1,
            ..Default::default()
        };
        b.chinese.wubi_pinyin_fallback = false;
        b.chinese.wubi_dynamic_freq = true;
        let round = parse_backup(&serde_json::to_string(&b).unwrap()).unwrap();
        assert!(!round.chinese.wubi_pinyin_fallback);
        assert!(round.chinese.wubi_dynamic_freq);
    }
}
