// SebType core: the settings every platform shares, in sebtype.conf. Apache-2.0, SebType.

use crate::core::lang_id;
use crate::types::Lang;

/// Fuzzy pinyin pairs (symmetric runtime bitfield in `Settings::fuzzy_pinyin`).
pub mod fuzzy {
    pub const Z_ZH: u16 = 1 << 0;
    pub const C_CH: u16 = 1 << 1;
    pub const S_SH: u16 = 1 << 2;
    pub const L_N: u16 = 1 << 3;
    pub const F_H: u16 = 1 << 4;
    pub const R_L: u16 = 1 << 5;
    pub const K_G: u16 = 1 << 6;
    pub const AN_ANG: u16 = 1 << 7;
    pub const EN_ENG: u16 = 1 << 8;
    pub const IN_ING: u16 = 1 << 9;
    pub const IAN_IANG: u16 = 1 << 10;
    pub const UAN_UANG: u16 = 1 << 11;
    pub const ALL: u16 = (1 << 12) - 1;
}

const FUZZY_NAMES: [(&str, u16); 12] = [
    ("z_zh", fuzzy::Z_ZH),
    ("c_ch", fuzzy::C_CH),
    ("s_sh", fuzzy::S_SH),
    ("l_n", fuzzy::L_N),
    ("f_h", fuzzy::F_H),
    ("r_l", fuzzy::R_L),
    ("k_g", fuzzy::K_G),
    ("an_ang", fuzzy::AN_ANG),
    ("en_eng", fuzzy::EN_ENG),
    ("in_ing", fuzzy::IN_ING),
    ("ian_iang", fuzzy::IAN_IANG),
    ("uan_uang", fuzzy::UAN_UANG),
];

/// A personal dictionary's English word as Android's user dictionary holds it: its frequency
/// (`1..=255`, `250` for a word added by hand), and the shortcut that offers it, if any (#380).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonalWord {
    pub word: String,
    pub frequency: i32,
    pub shortcut: String,
}

impl Default for PersonalWord {
    fn default() -> Self {
        Self {
            word: String::new(),
            frequency: 250,
            shortcut: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Languages that are on, in order. The first is Win+Space's home language on PCs (#93);
    /// the phone's 🌐 goes through them in this order.
    pub languages: Vec<Lang>,
    /// 中文's options. Unset leaves the engine's own.
    pub traditional: Option<bool>,
    pub full_width_punctuation: Option<bool>,
    pub emoji: Option<bool>,
    /// 中文's fuzzy pinyin pairs (bitfield of `fuzzy::*`), applied at runtime with zero redeploy.
    pub fuzzy_pinyin: u16,
    /// 五笔's Pinyin fallback / 混输 (`None` → `true` = Hybrid Wubi+Pinyin; `false` = Pure Wubi).
    pub wubi_pinyin_fallback: Option<bool>,
    /// 五笔's opt-in dynamic frequency reordering / 调频 (`None` → `false` = fixed collision order).
    pub wubi_dynamic_freq: Option<bool>,
    /// 日本語's: a space is always half-width.
    pub half_width_space: Option<bool>,
    /// 中文's pinyin in a row at the top of the PCs' candidate window (#447); off, inline in app.
    pub pinyin_row: bool,
    /// Candidates per page (default 6 on PC).
    pub page_size: i32,
    /// Learning from what is typed, in every language.
    pub learning: bool,
    /// Leaving a language commits what is typed (PCs' Win+Space, #301), or drops it (phone's 🌐).
    /// Platform-only, not serialized.
    pub commit_on_switch: bool,
    /// English options on the phone (not serialized).
    pub autocorrect: bool,
    pub double_space_period: bool,
    pub english_words: Vec<PersonalWord>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            languages: vec![Lang::English, Lang::Chinese, Lang::Japanese],
            traditional: None,
            full_width_punctuation: None,
            emoji: None,
            fuzzy_pinyin: 0,
            wubi_pinyin_fallback: None,
            wubi_dynamic_freq: None,
            half_width_space: None,
            pinyin_row: true,
            page_size: 6,
            learning: true,
            commit_on_switch: true,
            autocorrect: true,
            double_space_period: false,
            english_words: Vec::new(),
        }
    }
}

fn parse_fuzzy(value: &str) -> u16 {
    let mut mask = 0u16;
    for raw_tok in value.split(',') {
        let tok = raw_tok.trim().to_ascii_lowercase();
        for &(name, bit) in &FUZZY_NAMES {
            if tok == name {
                mask |= bit;
                break;
            }
        }
    }
    mask
}

fn serialize_fuzzy(mask: u16) -> String {
    let mut out = String::new();
    for &(name, bit) in &FUZZY_NAMES {
        if (mask & bit) != 0 {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(name);
        }
    }
    out
}

impl Settings {
    pub fn parse(ini: &str) -> Self {
        let mut s = Self::default();
        let mut section = String::new();
        let mut legacy_wubi = false;
        for raw_line in ini.lines() {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.len() > 1 && line.starts_with('[') && line.ends_with(']') {
                section.clear();
                section.push_str(&line[1..line.len() - 1]);
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let flag = |v: &str| v == "true";
            match section.as_str() {
                "Languages" if key == "Order" => {
                    s.languages.clear();
                    for id in value.split(',') {
                        for l in [Lang::English, Lang::Chinese, Lang::Wubi, Lang::Japanese] {
                            if id == lang_id(l) && !s.languages.contains(&l) {
                                s.languages.push(l);
                            }
                        }
                    }
                    if s.languages.is_empty() {
                        s.languages.push(Lang::English);
                    }
                }
                "Chinese" => match key {
                    "Traditional" => s.traditional = Some(flag(value)),
                    "FullWidthPunctuation" => s.full_width_punctuation = Some(flag(value)),
                    "Emoji" => s.emoji = Some(flag(value)),
                    "Fuzzy" => s.fuzzy_pinyin = parse_fuzzy(value),
                    // Legacy pre-#918 [Chinese] Scheme=wubi86 read-side migration:
                    // migrate zh -> wb in-place when wb is not already listed.
                    "Scheme" => legacy_wubi = value.trim().eq_ignore_ascii_case("wubi86"),
                    _ => {}
                },
                "Wubi" => match key {
                    "PinyinFallback" => s.wubi_pinyin_fallback = Some(flag(value)),
                    "DynamicFreq" => s.wubi_dynamic_freq = Some(flag(value)),
                    _ => {}
                },
                "Japanese" if key == "HalfWidthSpace" => {
                    s.half_width_space = Some(flag(value));
                }
                "Candidates" => match key {
                    "PinyinRow" => s.pinyin_row = value != "0",
                    "PageSize" => {
                        if let Ok(n) = value.parse::<i32>() {
                            if (1..=128).contains(&n) {
                                s.page_size = n;
                            }
                        }
                    }
                    _ => {}
                },
                "Learning" if key == "On" => {
                    s.learning = flag(value);
                }
                _ => {}
            }
        }
        if legacy_wubi && !s.languages.contains(&Lang::Wubi) {
            if let Some(pos) = s.languages.iter().position(|&l| l == Lang::Chinese) {
                s.languages[pos] = Lang::Wubi;
            }
        }
        s
    }

    pub fn serialize(&self) -> String {
        let mut order = String::new();
        for &l in &self.languages {
            if !order.is_empty() {
                order.push(',');
            }
            order.push_str(lang_id(l));
        }
        let mut out = format!("[Languages]\nOrder={order}\n");

        let mut chinese = String::new();
        let mut put = |key: &str, v: Option<bool>| {
            if let Some(b) = v {
                chinese.push_str(key);
                chinese.push('=');
                chinese.push_str(if b { "true" } else { "false" });
                chinese.push('\n');
            }
        };
        put("Traditional", self.traditional);
        put("FullWidthPunctuation", self.full_width_punctuation);
        put("Emoji", self.emoji);
        if self.fuzzy_pinyin != 0 {
            chinese.push_str("Fuzzy=");
            chinese.push_str(&serialize_fuzzy(self.fuzzy_pinyin));
            chinese.push('\n');
        }
        if !chinese.is_empty() {
            out.push_str("[Chinese]\n");
            out.push_str(&chinese);
        }

        let mut wubi = String::new();
        if self.wubi_pinyin_fallback == Some(false) {
            wubi.push_str("PinyinFallback=false\n");
        }
        if self.wubi_dynamic_freq == Some(true) {
            wubi.push_str("DynamicFreq=true\n");
        }
        if !wubi.is_empty() {
            out.push_str("[Wubi]\n");
            out.push_str(&wubi);
        }

        if let Some(hws) = self.half_width_space {
            out.push_str("[Japanese]\nHalfWidthSpace=");
            out.push_str(if hws { "true" } else { "false" });
            out.push('\n');
        }

        let mut candidates = String::new();
        if !self.pinyin_row {
            candidates.push_str("PinyinRow=0\n");
        }
        if self.page_size != 6 {
            candidates.push_str(&format!("PageSize={}\n", self.page_size));
        }
        if !candidates.is_empty() {
            out.push_str("[Candidates]\n");
            out.push_str(&candidates);
        }

        if !self.learning {
            out.push_str("[Learning]\nOn=false\n");
        }
        out
    }
}
