//! Cross-platform file import detection and Android personal dictionary (`userdictionary.json`)
//! serialization & diffing (#11, #14, #34, #923).

use crate::{mozc, rime};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const HEAD_BYTES: usize = 64 * 1024;
const WORDS_MAX_BYTES: usize = 4 * 1024 * 1024;

fn default_frequency() -> i32 {
    250
}

/// Wire schema of Android's `userdictionary.json` (backups & personal dictionary sync).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonalWordRecord {
    pub word: String,
    #[serde(default = "default_frequency")]
    pub frequency: i32,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(rename = "appId", default)]
    pub app_id: i32,
    #[serde(default)]
    pub shortcut: Option<String>,
}

impl PersonalWordRecord {
    pub fn is_japanese(&self) -> bool {
        self.locale.as_deref().and_then(|l| l.split('_').next()) == Some("ja")
    }

    pub fn key(&self) -> (&str, Option<&str>, Option<&str>) {
        (
            self.word.as_str(),
            self.locale.as_deref(),
            self.shortcut.as_deref(),
        )
    }
}

/// Parses a `userdictionary.json` JSON array.
pub fn parse_personal_words_json(text: &str) -> Result<Vec<PersonalWordRecord>, serde_json::Error> {
    serde_json::from_str(text)
}

/// Formats `PersonalWordRecord` entries as compact `userdictionary.json`.
pub fn format_personal_words_json(words: &[PersonalWordRecord]) -> String {
    serde_json::to_string(words).unwrap_or_else(|_| "[]".to_string())
}

/// Non-Japanese words sorted deterministically by `(locale, word, shortcut)` for `userdictionary.json` sync.
pub fn format_other_words_sync_file(words: &[PersonalWordRecord]) -> Vec<u8> {
    let mut others: Vec<&PersonalWordRecord> = words.iter().filter(|w| !w.is_japanese()).collect();
    others.sort_by(|a, b| {
        a.locale
            .as_deref()
            .cmp(&b.locale.as_deref())
            .then_with(|| a.word.cmp(&b.word))
            .then_with(|| a.shortcut.as_deref().cmp(&b.shortcut.as_deref()))
    });
    serde_json::to_vec(&others).unwrap_or_else(|_| b"[]".to_vec())
}

fn parse_other_words_lossy(bytes: &[u8]) -> Vec<PersonalWordRecord> {
    let text = String::from_utf8_lossy(bytes);
    parse_personal_words_json(&text).unwrap_or_default()
}

/// Words in another device's `userdictionary.json` (`new_bytes`) that its previous copy
/// (`old_bytes`) did not have and `own` lacks (preserving first-seen order, deduplicated by key).
pub fn diff_new_other_words(
    new_bytes: &[u8],
    old_bytes: Option<&[u8]>,
    own: &[PersonalWordRecord],
) -> Vec<PersonalWordRecord> {
    let old_list = old_bytes.map(parse_other_words_lossy).unwrap_or_default();
    let before: HashSet<(String, Option<String>, Option<String>)> = old_list
        .into_iter()
        .map(|w| (w.word, w.locale, w.shortcut))
        .collect();
    let have: HashSet<(String, Option<String>, Option<String>)> = own
        .iter()
        .map(|w| (w.word.clone(), w.locale.clone(), w.shortcut.clone()))
        .collect();
    let mut seen: HashSet<(String, Option<String>, Option<String>)> = HashSet::new();
    let mut out = Vec::new();
    for w in parse_other_words_lossy(new_bytes) {
        let k = (w.word.clone(), w.locale.clone(), w.shortcut.clone());
        if !before.contains(&k) && !have.contains(&k) && seen.insert(k) {
            out.push(w);
        }
    }
    out
}

/// Classification of an imported file (#11, #34).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DetectedImport {
    Backup,
    RimeWordList,
    RimeLearnedWords,
    MozcDictionary,
    EnglishWords { words: Vec<PersonalWordRecord> },
}

fn is_kana(c: char) -> bool {
    ('\u{3040}'..='\u{309F}').contains(&c)
        || ('\u{30A0}'..='\u{30FF}').contains(&c)
        || c == 'ー'
        || c == '・'
}

fn is_rime_learned_words(lines: &[&str]) -> bool {
    let Some(first) = lines.first().map(|l| l.trim_end()) else {
        return false;
    };
    if first == "# SebType zh_learned 1" {
        return true;
    }
    first == "# Rime user dictionary"
        && lines
            .iter()
            .take_while(|l| l.starts_with('#'))
            .any(|l| l.trim_end() == "#@/db_name\trime_ice")
}

fn is_rime_word_list(lines: &[&str]) -> bool {
    let Some(end) = lines.iter().position(|l| l.trim_end() == "...") else {
        return false;
    };
    let header: Vec<&str> = lines[..end].iter().map(|l| l.trim_end()).collect();
    let value = |key: &str| -> Option<&str> {
        let prefix = format!("{key}:");
        header.iter().find_map(|l| {
            l.strip_prefix(&prefix)
                .map(|rest| rest.trim().trim_matches(|c| c == '"' || c == '\''))
        })
    };
    if value("name").is_none_or(str::is_empty) || value("version").is_none() {
        return false;
    }
    match rime::parse_yaml_columns(&header) {
        None => true,
        Some(cols) => cols.iter().any(|c| c == "text") && cols.iter().any(|c| c == "code"),
    }
}

fn is_japanese_header(lines: &[&str]) -> bool {
    let Some(first) = lines.first() else {
        return false;
    };
    first.starts_with("!Microsoft IME Dictionary Tool")
        || first.starts_with("!!ATOK_TANGO_TEXT_HEADER")
}

fn is_japanese_user_dict(lines: &[&str]) -> bool {
    let entries: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| {
            !l.trim().is_empty()
                && !l.starts_with('#')
                && !l.starts_with('!')
                && !l.starts_with("//")
        })
        .take(20)
        .collect();
    if entries.is_empty() {
        return false;
    }
    entries.iter().all(|line| {
        let fields: Vec<String> = if line.contains('\t') {
            line.split('\t').map(str::to_string).collect()
        } else if line.contains(',') {
            mozc::parse_csv_line(line)
        } else {
            return false;
        };
        let reading = fields.first().map(|s| s.trim()).unwrap_or("");
        let word = fields.get(1).map(|s| s.trim()).unwrap_or("");
        fields.len() >= 3 && !reading.is_empty() && reading.chars().all(is_kana) && !word.is_empty()
    })
}

fn detect_english_words(bytes: &[u8]) -> Option<Vec<PersonalWordRecord>> {
    if bytes.len() >= WORDS_MAX_BYTES {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text).trim();
    if !trimmed.starts_with('[') {
        return None;
    }
    let words: Vec<PersonalWordRecord> = parse_personal_words_json(trimmed)
        .ok()?
        .into_iter()
        .filter(|w| !w.is_japanese())
        .collect();
    (!words.is_empty()).then_some(words)
}

/// Detects the import kind from `bytes` (up to `HEAD_MAX`), matching Android's `Import.of`.
/// If the 64 KB prefix is not valid Unicode (e.g. Shift-JIS/CP932), the caller may pass
/// `fallback_ja_head` decoded with its platform Shift-JIS codec.
pub fn detect_import(bytes: &[u8], fallback_ja_head: Option<&str>) -> Option<DetectedImport> {
    if bytes.len() >= 4 && bytes[0] == b'P' && bytes[1] == b'K' {
        return Some(DetectedImport::Backup);
    }
    let cut = bytes.len() > HEAD_BYTES;
    let head = &bytes[..bytes.len().min(HEAD_BYTES)];

    let utf8_lossy = String::from_utf8_lossy(head);
    let utf8_clean = utf8_lossy.strip_prefix('\u{feff}').unwrap_or(&utf8_lossy);
    let utf8_norm = utf8_clean.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = utf8_norm.lines().collect();
    if cut && !lines.is_empty() {
        lines.pop();
    }

    let ja_decoded = mozc::decode_user_dict_unicode(head, cut)
        .or_else(|| fallback_ja_head.map(str::to_string))
        .unwrap_or_else(|| utf8_lossy.as_ref().to_string());
    let ja_clean = ja_decoded.strip_prefix('\u{feff}').unwrap_or(&ja_decoded);
    let ja_norm = ja_clean.replace("\r\n", "\n").replace('\r', "\n");
    let mut ja_lines: Vec<&str> = ja_norm.lines().collect();
    if cut && !ja_lines.is_empty() {
        ja_lines.pop();
    }

    if is_rime_learned_words(&lines) {
        Some(DetectedImport::RimeLearnedWords)
    } else if is_rime_word_list(&lines) {
        Some(DetectedImport::RimeWordList)
    } else if is_japanese_header(&ja_lines) || is_japanese_user_dict(&ja_lines) {
        Some(DetectedImport::MozcDictionary)
    } else {
        detect_english_words(bytes).map(|words| DetectedImport::EnglishWords { words })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_all_import_kinds() {
        assert_eq!(
            detect_import(b"PK\x03\x04rest", None),
            Some(DetectedImport::Backup)
        );
        assert_eq!(
            detect_import(
                b"# SebType zh_learned 1\nni hao\t\xe4\xbd\xa0\xe5\xa5\xbd\t1\t1700000000\t0\n",
                None
            ),
            Some(DetectedImport::RimeLearnedWords)
        );
        assert_eq!(
            detect_import(b"# Rime user dictionary\n#@/db_name\trime_ice\n", None),
            Some(DetectedImport::RimeLearnedWords)
        );
        assert_eq!(
            detect_import(
                b"---\nname: mylist\nversion: \"1\"\n...\nword\tcode\n",
                None
            ),
            Some(DetectedImport::RimeWordList)
        );
        assert_eq!(
            detect_import(
                b"---\nname: nocode\nversion: \"1\"\ncolumns: [text, weight]\n...\nword\t10\n",
                None
            ),
            None
        );
        assert_eq!(
            detect_import("!Microsoft IME Dictionary Tool\r\n".as_bytes(), None),
            Some(DetectedImport::MozcDictionary)
        );
        assert_eq!(
            detect_import("\"りんご\",\"林檎\",\"普通名詞\"\n".as_bytes(), None),
            Some(DetectedImport::MozcDictionary)
        );
        // Legacy Mac Kotoeri CSV using CR-only line endings.
        assert_eq!(
            detect_import(
                "\"りんご\",\"林檎\",\"普通名詞\"\r\"みかん\",\"蜜柑\",\"普通名詞\"\r".as_bytes(),
                None
            ),
            Some(DetectedImport::MozcDictionary)
        );
        let en = r#"[{"word":"hello","frequency":250,"locale":"en","appId":0,"shortcut":null},{"word":"猫","frequency":250,"locale":"ja","appId":0,"shortcut":"ねこ\t1"}]"#.as_bytes();
        assert_eq!(
            detect_import(en, None),
            Some(DetectedImport::EnglishWords {
                words: vec![PersonalWordRecord {
                    word: "hello".into(),
                    frequency: 250,
                    locale: Some("en".into()),
                    app_id: 0,
                    shortcut: None,
                }]
            })
        );
    }

    #[test]
    fn diff_new_other_words_ignores_previously_seen_and_existing() {
        let old = br#"[{"word":"old","frequency":250,"locale":"en","appId":0,"shortcut":null}]"#;
        let new = br#"[{"word":"old","frequency":250,"locale":"en","appId":0,"shortcut":null},{"word":"mine","frequency":250,"locale":"en","appId":0,"shortcut":null},{"word":"fresh","frequency":250,"locale":"en","appId":0,"shortcut":"fr"}]"#;
        let own = vec![PersonalWordRecord {
            word: "mine".into(),
            frequency: 250,
            locale: Some("en".into()),
            app_id: 0,
            shortcut: None,
        }];
        let added = diff_new_other_words(new, Some(old), &own);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].word, "fresh");
        assert_eq!(added[0].shortcut.as_deref(), Some("fr"));
    }
}
