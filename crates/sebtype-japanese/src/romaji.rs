// SebType core: rule-driven Japanese romaji->kana FSM with char-level editing and mode transforms.
// Apache-2.0, SebType.

use std::sync::Arc;

use crate::dict::{
    append_utf8, hiragana_to_katakana, katakana_to_hiragana, to_full_width_ascii,
    to_half_width_ascii, to_half_width_katakana, utf8_codepoints, JaDict,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InputMode {
    #[default]
    Hiragana,
    FullKatakana,
    HalfKatakana,
    FullAlnum,
    HalfAlnum,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RomajiAtom {
    pub raw: String,
    pub hira: String,
    pub latin: bool,
    pub continuation: bool,
}

struct BuiltinRule {
    input: &'static str,
    output: &'static str,
    next: &'static str,
    desktop_only: bool,
}

const BUILTIN_RULES: &[BuiltinRule] = &[
    BuiltinRule {
        input: "-",
        output: "ー",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "~",
        output: "〜",
        next: "",
        desktop_only: true,
    },
    BuiltinRule {
        input: ".",
        output: "。",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: ",",
        output: "、",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "[",
        output: "「",
        next: "",
        desktop_only: true,
    },
    BuiltinRule {
        input: "]",
        output: "」",
        next: "",
        desktop_only: true,
    },
    BuiltinRule {
        input: "z/",
        output: "・",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "z.",
        output: "…",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "z,",
        output: "‥",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zh",
        output: "←",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zj",
        output: "↓",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zk",
        output: "↑",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zl",
        output: "→",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "z-",
        output: "〜",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "z[",
        output: "『",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "z]",
        output: "』",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "a",
        output: "あ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "i",
        output: "い",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "u",
        output: "う",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "e",
        output: "え",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "o",
        output: "お",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ka",
        output: "か",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ki",
        output: "き",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ku",
        output: "く",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ke",
        output: "け",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ko",
        output: "こ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "sa",
        output: "さ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "si",
        output: "し",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "shi",
        output: "し",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "su",
        output: "す",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "se",
        output: "せ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "so",
        output: "そ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ta",
        output: "た",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ti",
        output: "ち",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "chi",
        output: "ち",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tu",
        output: "つ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tsu",
        output: "つ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "te",
        output: "て",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "to",
        output: "と",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "na",
        output: "な",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ni",
        output: "に",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "nu",
        output: "ぬ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ne",
        output: "ね",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "no",
        output: "の",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ha",
        output: "は",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "hi",
        output: "ひ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "hu",
        output: "ふ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "fu",
        output: "ふ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "he",
        output: "へ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ho",
        output: "ほ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ma",
        output: "ま",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "mi",
        output: "み",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "mu",
        output: "む",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "me",
        output: "め",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "mo",
        output: "も",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ya",
        output: "や",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "yu",
        output: "ゆ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "yo",
        output: "よ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ra",
        output: "ら",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ri",
        output: "り",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ru",
        output: "る",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "re",
        output: "れ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ro",
        output: "ろ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "wa",
        output: "わ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "wi",
        output: "うぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "we",
        output: "うぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "wo",
        output: "を",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "nn",
        output: "ん",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "n'",
        output: "ん",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xn",
        output: "ん",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ga",
        output: "が",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "gi",
        output: "ぎ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "gu",
        output: "ぐ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ge",
        output: "げ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "go",
        output: "ご",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "za",
        output: "ざ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zi",
        output: "じ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ji",
        output: "じ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zu",
        output: "ず",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ze",
        output: "ぜ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zo",
        output: "ぞ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "da",
        output: "だ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "di",
        output: "ぢ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "du",
        output: "づ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "de",
        output: "で",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "do",
        output: "ど",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ba",
        output: "ば",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "bi",
        output: "び",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "bu",
        output: "ぶ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "be",
        output: "べ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "bo",
        output: "ぼ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pa",
        output: "ぱ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pi",
        output: "ぴ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pu",
        output: "ぷ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pe",
        output: "ぺ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "po",
        output: "ぽ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "va",
        output: "ゔぁ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "vi",
        output: "ゔぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "vu",
        output: "ゔ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ve",
        output: "ゔぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "vo",
        output: "ゔぉ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "fa",
        output: "ふぁ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "fi",
        output: "ふぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "fe",
        output: "ふぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "fo",
        output: "ふぉ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xa",
        output: "ぁ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xi",
        output: "ぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xu",
        output: "ぅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xe",
        output: "ぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xo",
        output: "ぉ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "la",
        output: "ぁ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "li",
        output: "ぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "lu",
        output: "ぅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "le",
        output: "ぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "lo",
        output: "ぉ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xtu",
        output: "っ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xtsu",
        output: "っ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ltu",
        output: "っ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ltsu",
        output: "っ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xya",
        output: "ゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xyu",
        output: "ゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xyo",
        output: "ょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "lya",
        output: "ゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "lyu",
        output: "ゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "lyo",
        output: "ょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xwa",
        output: "ゎ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "lwa",
        output: "ゎ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xka",
        output: "ヵ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "lka",
        output: "ヵ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xke",
        output: "ヶ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "lke",
        output: "ヶ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "kya",
        output: "きゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "kyi",
        output: "きぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "kyu",
        output: "きゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "kye",
        output: "きぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "kyo",
        output: "きょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "gya",
        output: "ぎゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "gyi",
        output: "ぎぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "gyu",
        output: "ぎゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "gye",
        output: "ぎぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "gyo",
        output: "ぎょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "sya",
        output: "しゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "syi",
        output: "しぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "syu",
        output: "しゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "sye",
        output: "しぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "syo",
        output: "しょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "sha",
        output: "しゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "shu",
        output: "しゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "she",
        output: "しぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "sho",
        output: "しょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zya",
        output: "じゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zyi",
        output: "じぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zyu",
        output: "じゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zye",
        output: "じぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zyo",
        output: "じょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ja",
        output: "じゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ju",
        output: "じゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "je",
        output: "じぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "jo",
        output: "じょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "jya",
        output: "じゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "jyi",
        output: "じぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "jyu",
        output: "じゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "jye",
        output: "じぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "jyo",
        output: "じょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tya",
        output: "ちゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tyi",
        output: "ちぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tyu",
        output: "ちゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tye",
        output: "ちぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tyo",
        output: "ちょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "cha",
        output: "ちゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "chu",
        output: "ちゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "che",
        output: "ちぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "cho",
        output: "ちょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "cya",
        output: "ちゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "cyi",
        output: "ちぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "cyu",
        output: "ちゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "cye",
        output: "ちぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "cyo",
        output: "ちょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dya",
        output: "ぢゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dyi",
        output: "ぢぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dyu",
        output: "ぢゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dye",
        output: "ぢぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dyo",
        output: "ぢょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "nya",
        output: "にゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "nyi",
        output: "にぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "nyu",
        output: "にゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "nye",
        output: "にぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "nyo",
        output: "にょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "hya",
        output: "ひゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "hyi",
        output: "ひぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "hyu",
        output: "ひゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "hye",
        output: "ひぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "hyo",
        output: "ひょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "bya",
        output: "びゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "byi",
        output: "びぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "byu",
        output: "びゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "bye",
        output: "びぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "byo",
        output: "びょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pya",
        output: "ぴゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pyi",
        output: "ぴぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pyu",
        output: "ぴゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pye",
        output: "ぴぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pyo",
        output: "ぴょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "mya",
        output: "みゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "myi",
        output: "みぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "myu",
        output: "みゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "mye",
        output: "みぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "myo",
        output: "みょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "rya",
        output: "りゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ryi",
        output: "りぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ryu",
        output: "りゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "rye",
        output: "りぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ryo",
        output: "りょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tha",
        output: "てゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "thi",
        output: "てぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "thu",
        output: "てゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "the",
        output: "てぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tho",
        output: "てょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dha",
        output: "でゃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dhi",
        output: "でぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dhu",
        output: "でゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dhe",
        output: "でぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dho",
        output: "でょ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tsa",
        output: "つぁ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tsi",
        output: "つぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tse",
        output: "つぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tso",
        output: "つぉ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "whi",
        output: "うぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "whe",
        output: "うぇ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "who",
        output: "うぉ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "t'i",
        output: "てぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "d'i",
        output: "でぃ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "t'u",
        output: "とぅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "d'u",
        output: "どぅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "t'yu",
        output: "てゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "d'yu",
        output: "でゅ",
        next: "",
        desktop_only: false,
    },
    BuiltinRule {
        input: "kk",
        output: "っ",
        next: "k",
        desktop_only: false,
    },
    BuiltinRule {
        input: "gg",
        output: "っ",
        next: "g",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ss",
        output: "っ",
        next: "s",
        desktop_only: false,
    },
    BuiltinRule {
        input: "zz",
        output: "っ",
        next: "z",
        desktop_only: false,
    },
    BuiltinRule {
        input: "jj",
        output: "っ",
        next: "j",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tt",
        output: "っ",
        next: "t",
        desktop_only: false,
    },
    BuiltinRule {
        input: "tch",
        output: "っ",
        next: "ch",
        desktop_only: false,
    },
    BuiltinRule {
        input: "dd",
        output: "っ",
        next: "d",
        desktop_only: false,
    },
    BuiltinRule {
        input: "hh",
        output: "っ",
        next: "h",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ff",
        output: "っ",
        next: "f",
        desktop_only: false,
    },
    BuiltinRule {
        input: "bb",
        output: "っ",
        next: "b",
        desktop_only: false,
    },
    BuiltinRule {
        input: "pp",
        output: "っ",
        next: "p",
        desktop_only: false,
    },
    BuiltinRule {
        input: "mm",
        output: "っ",
        next: "m",
        desktop_only: false,
    },
    BuiltinRule {
        input: "yy",
        output: "っ",
        next: "y",
        desktop_only: false,
    },
    BuiltinRule {
        input: "rr",
        output: "っ",
        next: "r",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ww",
        output: "っ",
        next: "w",
        desktop_only: false,
    },
    BuiltinRule {
        input: "www",
        output: "w",
        next: "ww",
        desktop_only: false,
    },
    BuiltinRule {
        input: "cc",
        output: "っ",
        next: "c",
        desktop_only: false,
    },
    BuiltinRule {
        input: "vv",
        output: "っ",
        next: "v",
        desktop_only: false,
    },
    BuiltinRule {
        input: "qq",
        output: "っ",
        next: "q",
        desktop_only: false,
    },
    BuiltinRule {
        input: "xx",
        output: "っ",
        next: "x",
        desktop_only: false,
    },
    BuiltinRule {
        input: "ll",
        output: "っ",
        next: "l",
        desktop_only: false,
    },
];

fn apply_case_cycle(raw: &str, cycle: i32) -> String {
    let c = cycle.rem_euclid(3);
    if c == 0 {
        return raw.to_owned();
    }
    if c == 1 {
        return raw.to_ascii_uppercase();
    }
    // c == 2: Capitalized (first ASCII letter upper, rest ASCII lower)
    let mut out = String::with_capacity(raw.len());
    let mut first = true;
    for ch in raw.chars() {
        if first && ch.is_ascii_lowercase() {
            out.push(ch.to_ascii_uppercase());
            first = false;
        } else if !first && ch.is_ascii_uppercase() {
            out.push(ch.to_ascii_lowercase());
        } else {
            if ch.is_ascii_alphabetic() {
                first = false;
            }
            out.push(ch);
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RomajiMatch<'a> {
    pub is_prefix: bool,
    pub has_exact: bool,
    pub has_children: bool,
    pub output: &'a str,
    pub next: &'a str,
}

#[derive(Clone)]
struct TrieNode {
    children: [i32; 128],
    rule_idx: i32,
    has_child: bool,
}

impl Default for TrieNode {
    fn default() -> Self {
        Self {
            children: [-1; 128],
            rule_idx: -1,
            has_child: false,
        }
    }
}

#[derive(Clone)]
struct Rule {
    output: String,
    next: String,
}

#[derive(Clone, Default)]
pub struct RomajiTable {
    nodes: Vec<TrieNode>,
    rules: Vec<Rule>,
}

impl RomajiTable {
    pub fn new() -> Self {
        Self::default()
    }

    fn clear(&mut self) {
        self.nodes.clear();
        self.rules.clear();
        self.nodes.push(TrieNode::default());
    }

    fn add_rule(&mut self, input: &str, output: &str, next: &str) {
        if input.is_empty() || !input.is_ascii() {
            return;
        }
        let mut cur = 0usize;
        for &b in input.as_bytes() {
            let bi = b as usize;
            if self.nodes[cur].children[bi] < 0 {
                let nxt = self.nodes.len() as i32;
                self.nodes[cur].children[bi] = nxt;
                self.nodes[cur].has_child = true;
                self.nodes.push(TrieNode::default());
            }
            cur = self.nodes[cur].children[bi] as usize;
        }
        let ridx = self.rules.len() as i32;
        self.rules.push(Rule {
            output: output.to_owned(),
            next: next.to_owned(),
        });
        self.nodes[cur].rule_idx = ridx;
    }

    pub fn load_from_dict(&mut self, dict: Option<&JaDict>, touch: bool) {
        let Some(dict) = dict else {
            self.load_builtin(touch);
            return;
        };
        if !dict.valid() || dict.roma_rule_count() == 0 {
            self.load_builtin(touch);
            return;
        }
        self.clear();
        let n = dict.roma_rule_count();
        for i in 0..n {
            let Some(r) = dict.roma_rule_at(i) else {
                continue;
            };
            if r.input.is_empty() {
                continue;
            }
            if touch && r.desktop_only {
                continue;
            }
            self.add_rule(r.input, r.output, r.next);
        }
    }

    pub fn load_builtin(&mut self, touch: bool) {
        self.clear();
        for r in BUILTIN_RULES {
            if touch && r.desktop_only {
                continue;
            }
            self.add_rule(r.input, r.output, r.next);
        }
    }

    pub fn lookup(&self, seq: &str) -> RomajiMatch<'_> {
        let mut m = RomajiMatch::default();
        if self.nodes.is_empty() || seq.is_empty() {
            return m;
        }
        let mut cur = 0usize;
        for &b in seq.as_bytes() {
            if b >= 128 {
                return m;
            }
            let nxt = self.nodes[cur].children[b as usize];
            if nxt < 0 {
                return m;
            }
            cur = nxt as usize;
        }
        m.is_prefix = true;
        m.has_children = self.nodes[cur].has_child;
        let ridx = self.nodes[cur].rule_idx;
        if ridx >= 0 {
            let rule = &self.rules[ridx as usize];
            m.has_exact = true;
            m.output = &rule.output;
            m.next = &rule.next;
        }
        m
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RomajiSnapshot {
    pub atoms: Vec<RomajiAtom>,
    pub cursor: usize,
    pub pending: String,
    pub latin_run: bool,
}

#[derive(Default)]
pub struct RomajiBuffer {
    table: Option<Arc<RomajiTable>>,
    touch: bool,
    mode: InputMode,
    atoms: Vec<RomajiAtom>,
    cursor: usize,
    pending: String,
    latin_run: bool,
}

impl RomajiBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn init(&mut self, table: Arc<RomajiTable>, touch: bool) {
        self.table = Some(table);
        self.touch = touch;
        self.clear();
    }

    pub fn clear(&mut self) {
        self.atoms.clear();
        self.cursor = 0;
        self.pending.clear();
        self.latin_run = false;
    }

    #[inline]
    pub fn empty(&self) -> bool {
        self.atoms.is_empty() && self.pending.is_empty()
    }

    #[inline]
    pub fn atom_count(&self) -> usize {
        self.atoms.len()
    }

    #[inline]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    #[inline]
    pub fn pending(&self) -> &str {
        &self.pending
    }

    #[inline]
    pub fn in_latin_run(&self) -> bool {
        self.latin_run
    }

    #[inline]
    pub fn mode(&self) -> InputMode {
        self.mode
    }

    #[inline]
    pub fn set_mode(&mut self, mode: InputMode) {
        self.mode = mode;
    }

    pub fn snapshot(&self) -> RomajiSnapshot {
        RomajiSnapshot {
            atoms: self.atoms.clone(),
            cursor: self.cursor,
            pending: self.pending.clone(),
            latin_run: self.latin_run,
        }
    }

    pub fn restore(&mut self, s: &RomajiSnapshot) {
        self.atoms = s.atoms.clone();
        self.cursor = s.cursor.min(self.atoms.len());
        self.pending = s.pending.clone();
        self.latin_run = s.latin_run;
    }

    pub fn drop_prefix_atoms(&mut self, n: usize) {
        if n >= self.atoms.len() {
            self.atoms.clear();
            self.cursor = 0;
            return;
        }
        self.atoms.drain(0..n);
        self.cursor = self.cursor.saturating_sub(n);
        let mut k = 0;
        while k < self.atoms.len() && self.atoms[k].continuation {
            self.atoms[k].continuation = false;
            k += 1;
        }
    }

    fn detach_continuation_at(&mut self, idx: usize, clear_preceding: bool) {
        let mut k = idx;
        while k < self.atoms.len() && self.atoms[k].continuation {
            self.atoms[k].continuation = false;
            k += 1;
        }
        if clear_preceding {
            let mut j = idx;
            while j > 0 {
                j -= 1;
                let was_cont = self.atoms[j].continuation;
                self.atoms[j].raw.clear();
                self.atoms[j].continuation = false;
                if !was_cont {
                    break;
                }
            }
        }
    }

    fn insert_atom(&mut self, raw: String, hira: String, latin: bool) {
        self.insert_atom_with_cont(raw, hira, latin, false);
    }

    fn insert_atom_with_cont(
        &mut self,
        raw: String,
        hira: String,
        latin: bool,
        continuation: bool,
    ) {
        if !continuation && self.atoms.get(self.cursor).is_some_and(|a| a.continuation) {
            self.detach_continuation_at(self.cursor, true);
        }
        self.atoms.insert(
            self.cursor,
            RomajiAtom {
                raw,
                hira,
                latin,
                continuation,
            },
        );
        self.cursor += 1;
    }

    fn emit_string_as_atoms(&mut self, raw: &str, hira: &str, latin: bool) {
        let cps = utf8_codepoints(hira);
        if cps.is_empty() {
            return;
        }
        if cps.len() == 1 {
            self.insert_atom(raw.to_owned(), hira.to_owned(), latin);
            return;
        }
        for (i, &cp) in cps.iter().enumerate() {
            let mut ch_utf8 = String::new();
            append_utf8(cp, &mut ch_utf8);
            let atom_raw = if i == 0 {
                raw.to_owned()
            } else {
                String::new()
            };
            self.insert_atom_with_cont(atom_raw, ch_utf8, latin, i > 0);
        }
    }

    pub fn insert_char(&mut self, cp: u32, shift_held: bool) {
        if cp >= 0x80 {
            self.finalize_pending();
            self.latin_run = false;
            let mut utf8 = String::new();
            append_utf8(cp, &mut utf8);
            let hira = katakana_to_hiragana(&utf8);
            self.insert_atom(utf8, hira, false);
            return;
        }
        let c = cp as u8 as char;

        if matches!(self.mode, InputMode::FullAlnum | InputMode::HalfAlnum) {
            self.finalize_pending();
            let s = c.to_string();
            self.insert_atom(s.clone(), s, true);
            return;
        }

        if !self.touch {
            let is_upper = c.is_ascii_uppercase();
            let is_lower = c.is_ascii_lowercase();
            if is_upper && (shift_held || !self.latin_run) {
                self.finalize_pending();
                self.latin_run = true;
                let s = c.to_string();
                self.insert_atom(s.clone(), s, true);
                return;
            }
            if self.latin_run {
                if is_lower || is_upper || c.is_ascii_digit() || matches!(c, '_' | '-' | '.' | '\'')
                {
                    let s = c.to_string();
                    self.insert_atom(s.clone(), s, true);
                    return;
                }
                self.latin_run = false;
            }
        } else if c.is_ascii_uppercase() {
            self.feed_romaji_byte(c.to_ascii_lowercase());
            return;
        }

        self.feed_romaji_byte(c);
    }

    fn feed_romaji_byte(&mut self, c: char) {
        let Some(table) = self.table.clone() else {
            let s = c.to_string();
            self.insert_atom(s.clone(), s, false);
            return;
        };
        self.pending.push(c);

        for _ in 0..16 {
            if self.pending.is_empty() {
                break;
            }
            let m = table.lookup(&self.pending);
            if m.has_exact && !m.has_children {
                let mut raw_consumed = self.pending.clone();
                if !m.next.is_empty() && raw_consumed.len() >= m.next.len() {
                    raw_consumed.truncate(raw_consumed.len() - m.next.len());
                }
                let output = m.output.to_owned();
                let next = m.next.to_owned();
                self.emit_string_as_atoms(&raw_consumed, &output, false);
                self.pending = next;
                return;
            }
            if m.is_prefix {
                return;
            }

            let mut best_len = 0usize;
            let mut best_out = String::new();
            let mut best_next = String::new();
            for len in (1..self.pending.len()).rev() {
                let pm = table.lookup(&self.pending[..len]);
                if pm.has_exact {
                    best_len = len;
                    best_out = pm.output.to_owned();
                    best_next = pm.next.to_owned();
                    break;
                }
            }
            if best_len > 0 {
                let mut raw_consumed = self.pending[..best_len].to_owned();
                if best_len == 2
                    && raw_consumed == "ww"
                    && !self.pending.as_bytes().get(2).is_some_and(|b| {
                        matches!(b, b'a' | b'i' | b'u' | b'e' | b'o' | b'y' | b'h')
                    })
                {
                    let lit = self.pending.remove(0).to_string();
                    self.insert_atom(lit.clone(), lit, false);
                    continue;
                }
                if !best_next.is_empty() && raw_consumed.len() >= best_next.len() {
                    raw_consumed.truncate(raw_consumed.len() - best_next.len());
                }
                let rest = format!("{}{}", best_next, &self.pending[best_len..]);
                self.emit_string_as_atoms(&raw_consumed, &best_out, false);
                self.pending = rest;
                continue;
            }

            if self.pending.as_bytes()[0] == b'n' {
                self.emit_string_as_atoms("n", "ん", false);
                self.pending.remove(0);
                continue;
            }

            let lit = self.pending.remove(0).to_string();
            self.insert_atom(lit.clone(), lit, false);
        }
    }

    pub fn finalize_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        if !self.pending.bytes().all(|b| b == b'w') {
            if let Some(table) = self.table.clone() {
                let m = table.lookup(&self.pending);
                if m.has_exact {
                    let mut raw_consumed = self.pending.clone();
                    if !m.next.is_empty() && raw_consumed.len() >= m.next.len() {
                        raw_consumed.truncate(raw_consumed.len() - m.next.len());
                    }
                    let output = m.output.to_owned();
                    let next = m.next.to_owned();
                    self.emit_string_as_atoms(&raw_consumed, &output, false);
                    self.pending = next;
                }
            }
        }
        if self.pending == "n" {
            self.emit_string_as_atoms("n", "ん", false);
            self.pending.clear();
            return;
        }
        if !self.pending.is_empty() {
            let rem = std::mem::take(&mut self.pending);
            for ch in rem.chars() {
                let s = ch.to_string();
                self.insert_atom(s.clone(), s, false);
            }
        }
    }

    pub fn backspace(&mut self) -> bool {
        if !self.pending.is_empty() {
            self.pending.pop();
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        let idx = self.cursor - 1;
        let removed = self.atoms.remove(idx);
        self.cursor -= 1;
        self.detach_continuation_at(idx, removed.continuation);
        if self.atoms.is_empty() {
            self.latin_run = false;
        }
        true
    }

    pub fn del(&mut self) -> bool {
        if !self.pending.is_empty() {
            self.finalize_pending();
        }
        if self.cursor >= self.atoms.len() {
            return false;
        }
        let idx = self.cursor;
        let removed = self.atoms.remove(idx);
        self.detach_continuation_at(idx, removed.continuation);
        if self.atoms.is_empty() {
            self.latin_run = false;
        }
        true
    }

    pub fn move_cursor_left(&mut self) {
        self.finalize_pending();
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }

    pub fn move_cursor_right(&mut self) {
        self.finalize_pending();
        if self.cursor < self.atoms.len() {
            self.cursor += 1;
        }
    }

    pub fn move_cursor_home(&mut self) {
        self.finalize_pending();
        self.cursor = 0;
    }

    pub fn move_cursor_end(&mut self) {
        self.finalize_pending();
        self.cursor = self.atoms.len();
    }

    pub fn move_cursor_to(&mut self, char_pos: usize) {
        self.finalize_pending();
        self.cursor = char_pos.min(self.atoms.len());
    }

    pub fn reading(&self, finalize_for_query: bool) -> String {
        let mut out = String::with_capacity(self.atoms.len() * 3 + self.pending.len() + 3);
        for a in &self.atoms[..self.cursor] {
            out.push_str(&a.hira);
        }
        if !self.pending.is_empty() {
            if finalize_for_query && self.pending == "n" {
                out.push('ん');
            } else if finalize_for_query && !self.pending.bytes().all(|b| b == b'w') {
                if let Some(ref table) = self.table {
                    let m = table.lookup(&self.pending);
                    if m.has_exact {
                        out.push_str(m.output);
                        out.push_str(m.next);
                    } else {
                        out.push_str(&self.pending);
                    }
                } else {
                    out.push_str(&self.pending);
                }
            } else {
                out.push_str(&self.pending);
            }
        }
        for a in &self.atoms[self.cursor..] {
            out.push_str(&a.hira);
        }
        out
    }

    fn push_raw_atoms(atoms: &[RomajiAtom], out: &mut String, has_lead: &mut bool) {
        for a in atoms {
            if a.latin {
                *has_lead = false;
                out.push_str(&a.raw);
                continue;
            }
            if a.continuation && *has_lead {
                continue;
            }
            if a.raw.is_empty() {
                *has_lead = false;
                out.push_str(&a.hira);
            } else {
                *has_lead = !a.continuation;
                out.push_str(&a.raw);
            }
        }
    }

    pub fn raw_ascii(&self) -> String {
        let mut out = String::with_capacity(self.atoms.len() * 2 + self.pending.len());
        let mut has_lead = false;
        Self::push_raw_atoms(&self.atoms[..self.cursor], &mut out, &mut has_lead);
        if !self.pending.is_empty() {
            has_lead = false;
            out.push_str(&self.pending);
        }
        Self::push_raw_atoms(&self.atoms[self.cursor..], &mut out, &mut has_lead);
        out
    }

    pub fn reading_slice(&self, start_atom: usize, end_atom: usize) -> String {
        let end = end_atom.min(self.atoms.len());
        let start = start_atom.min(end);
        let mut out = String::new();
        for a in &self.atoms[start..end] {
            out.push_str(&a.hira);
        }
        out
    }

    pub fn raw_slice(&self, start_atom: usize, end_atom: usize) -> String {
        let end = end_atom.min(self.atoms.len());
        let start = start_atom.min(end);
        let split_tail_start = if start < end && self.atoms.get(end).is_some_and(|a| a.continuation)
        {
            let mut j = end;
            while j > start {
                j -= 1;
                if !self.atoms[j].continuation {
                    break;
                }
            }
            if !self.atoms[j].continuation && !self.atoms[j].raw.is_empty() && !self.atoms[j].latin
            {
                j
            } else {
                end
            }
        } else {
            end
        };
        let mut out = String::new();
        let mut has_lead = false;
        Self::push_raw_atoms(
            &self.atoms[start..split_tail_start],
            &mut out,
            &mut has_lead,
        );
        for a in &self.atoms[split_tail_start..end] {
            out.push_str(&a.hira);
        }
        out
    }

    pub fn display_text(&self) -> (String, i32) {
        let render_atom = |a: &RomajiAtom, has_lead: &mut bool| -> String {
            if a.latin {
                *has_lead = false;
                return if self.mode == InputMode::FullAlnum {
                    to_full_width_ascii(&a.raw)
                } else {
                    a.raw.clone()
                };
            }
            match self.mode {
                InputMode::Hiragana => {
                    *has_lead = !a.continuation && !a.raw.is_empty();
                    a.hira.clone()
                }
                InputMode::FullKatakana => {
                    *has_lead = !a.continuation && !a.raw.is_empty();
                    hiragana_to_katakana(&a.hira)
                }
                InputMode::HalfKatakana => {
                    *has_lead = !a.continuation && !a.raw.is_empty();
                    to_half_width_katakana(&a.hira)
                }
                InputMode::FullAlnum => {
                    if a.continuation && *has_lead {
                        String::new()
                    } else {
                        *has_lead = !a.continuation && !a.raw.is_empty();
                        to_full_width_ascii(if a.raw.is_empty() { &a.hira } else { &a.raw })
                    }
                }
                InputMode::HalfAlnum => {
                    if a.continuation && *has_lead {
                        String::new()
                    } else {
                        *has_lead = !a.continuation && !a.raw.is_empty();
                        if a.raw.is_empty() {
                            to_half_width_ascii(&a.hira)
                        } else {
                            a.raw.clone()
                        }
                    }
                }
            }
        };

        let mut has_lead = false;
        let mut out = String::with_capacity(self.atoms.len() * 3 + self.pending.len());
        for a in &self.atoms[..self.cursor] {
            out.push_str(&render_atom(a, &mut has_lead));
        }
        if !self.pending.is_empty() {
            has_lead = false;
            if self.mode == InputMode::FullAlnum {
                out.push_str(&to_full_width_ascii(&self.pending));
            } else {
                out.push_str(&self.pending);
            }
        }
        let cur_byte = out.len() as i32;
        for a in &self.atoms[self.cursor..] {
            out.push_str(&render_atom(a, &mut has_lead));
        }
        (out, cur_byte)
    }

    pub fn to_hiragana(reading: &str) -> String {
        katakana_to_hiragana(reading)
    }

    pub fn to_full_katakana(reading: &str) -> String {
        hiragana_to_katakana(reading)
    }

    pub fn to_half_width(reading: &str, raw: &str) -> String {
        let hk = to_half_width_katakana(reading);
        if !hk.is_empty() {
            hk
        } else {
            to_half_width_ascii(raw)
        }
    }

    pub fn to_full_alnum(raw: &str, cycle: i32) -> String {
        to_full_width_ascii(&apply_case_cycle(raw, cycle))
    }

    pub fn to_half_alnum(raw: &str, cycle: i32) -> String {
        to_half_width_ascii(&apply_case_cycle(raw, cycle))
    }
}
