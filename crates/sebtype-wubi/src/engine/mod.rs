//! Wubi 86 input engine implementation ([`WubiEngine`] and [`make_wubi`]).

mod candidates;
mod pinyin_detect;
mod punct;

use std::collections::{HashSet, VecDeque};
use std::mem;
use std::sync::Arc;

use sebtype_core::{
    is_modifier, keysym, modifier, Candidate, Engine, Field, Key, Preedit, RecentContext, Segment,
    Settings,
};

use self::candidates::WubiCandidate;
use self::pinyin_detect::{
    is_leading_z_pinyin, is_plausible_pinyin_prefix, is_single_pinyin_syllable,
    is_z_prefixed_pinyin,
};
use self::punct::PunctuationState;
use crate::dict::{is_all_han, is_valid_wubi_code, is_valid_wubi_pattern, WubiDict};
use crate::store::WubiStore;

const ISO_LEFT_TAB: u32 = 0xfe20;
const KP_TAB: u32 = 0xff89;
const MAX_RAW_INPUT: usize = 64;
const LM_RANK_WEIGHT: f32 = 2.5;
const SESSION_BOOST: f32 = 0.8;
const LM_MAX_SCORED: usize = 12;
const MAX_CONTEXT_BYTES: usize = 1024;
const AUTO_PHRASE_MAX_CHARS: usize = 4;
const AUTO_PHRASE_LRU_CAP: usize = 128;

pub(super) struct LmCache {
    pub(super) raw_input: String,
    pub(super) eff_ctx: String,
    pub(super) texts: Vec<String>,
    pub(super) scores: Vec<f32>,
}

/// Lightweight in-memory tracker for safe 2-sighting sequential auto-phrase creation (自动造词).
#[derive(Default)]
struct AutoPhraseTracker {
    buf: String,
    char_count: usize,
    commit_count: usize,
    overflowed: bool,
    seen_once: VecDeque<String>,
}

pub type LmScorer = Box<dyn FnMut(&str, &[String]) -> Vec<f32> + Send>;

/// Configuration for creating a [`WubiEngine`].
#[derive(Default)]
pub struct WubiPaths {
    /// Path to `wb86.dict` (or container path when `dict_length > 0`).
    pub dict_file: String,
    /// Direct container mmap offset.
    pub dict_offset: i64,
    /// `0` means whole file.
    pub dict_length: i64,
    /// Directory for `wb86_learned.tsv` and shared `zh_my_words.tsv`.
    pub user_dir: String,
    /// Optional Pinyin engine for Pinyin fallback / 混输 (e.g. `sebtype-pinyin`).
    pub pinyin_fallback: Option<Box<dyn Engine>>,
    /// Optional plain-text LM scorer for tie-breaking multi-candidate 4-key Wubi codes.
    pub lm_score: Option<LmScorer>,
}

fn digit_of(sym: u32) -> Option<u8> {
    if (b'0' as u32..=b'9' as u32).contains(&sym) {
        Some((sym - b'0' as u32) as u8)
    } else if (keysym::KP_0..=keysym::KP_9).contains(&sym) {
        Some((sym - keysym::KP_0) as u8)
    } else {
        None
    }
}

fn is_committing_punct(sym: u32) -> bool {
    if !(0x21..=0x7e).contains(&sym) {
        return false;
    }
    let c = sym as u8;
    !c.is_ascii_alphanumeric() && !matches!(c, b'-' | b'=' | b'[' | b']')
}

/// Interactive Wubi 86 input method engine implementing [`sebtype_core::Engine`].
pub struct WubiEngine {
    dict: WubiDict,
    store: WubiStore,
    pinyin_fallback: Option<Box<dyn Engine>>,
    lm_score: Option<LmScorer>,

    field: Field,
    plain: bool,
    latin: bool,
    caps_lock: bool,
    latin_before_caps: bool,
    traditional: bool,
    full_width_punct: bool,
    pinyin_fallback_enabled: bool,
    dynamic_freq: bool,
    learning: bool,
    page_size: i32,
    recent: Option<Arc<RecentContext>>,
    recent_scope: String,

    punct: PunctuationState,

    raw_input: String,
    cursor_pos: usize,
    highlighted: i32,
    commit: String,
    context_before: String,
    host_context_known: bool,

    cands: Vec<WubiCandidate>,
    pinyin_preedit: String,
    cands_exhausted: bool,
    force_pinyin_mode: bool,
    lm_cache: Option<LmCache>,
    auto_phrase: AutoPhraseTracker,
}

impl WubiEngine {
    pub fn new(paths: WubiPaths) -> Self {
        let mut dict = WubiDict::new();
        if !paths.dict_file.is_empty() {
            dict.open_file(&paths.dict_file, paths.dict_offset, paths.dict_length);
        }
        let mut store = WubiStore::new();
        store.init(paths.user_dir, Some(&dict), None);
        let mut pinyin_fallback = paths.pinyin_fallback;
        if let Some(ref mut pf) = pinyin_fallback {
            let py_settings = Settings {
                traditional: Some(false),
                ..Settings::default()
            };
            pf.apply_settings(&py_settings, false);
            pf.set_alternate(false);
        }
        Self {
            dict,
            store,
            pinyin_fallback,
            lm_score: paths.lm_score,
            field: Field::Text,
            plain: false,
            latin: false,
            caps_lock: false,
            latin_before_caps: false,
            traditional: false,
            full_width_punct: true,
            pinyin_fallback_enabled: true,
            dynamic_freq: false,
            learning: true,
            page_size: 6,
            recent: None,
            recent_scope: String::new(),
            punct: PunctuationState::default(),
            raw_input: String::new(),
            cursor_pos: 0,
            highlighted: 0,
            commit: String::new(),
            context_before: String::new(),
            host_context_known: false,
            cands: Vec::new(),
            pinyin_preedit: String::new(),
            cands_exhausted: false,
            force_pinyin_mode: false,
            lm_cache: None,
            auto_phrase: AutoPhraseTracker::default(),
        }
    }

    pub fn dict(&self) -> &WubiDict {
        &self.dict
    }

    pub(super) fn pinyin_active(&self) -> bool {
        self.pinyin_fallback_enabled && self.pinyin_fallback.is_some()
    }

    fn clear_composition(&mut self) {
        self.raw_input.clear();
        self.cursor_pos = 0;
        self.highlighted = 0;
        self.force_pinyin_mode = false;
        self.invalidate();
    }

    fn invalidate(&mut self) {
        self.cands.clear();
        self.pinyin_preedit.clear();
        self.cands_exhausted = false;
        self.lm_cache = None;
    }

    fn discard_phrase_buffer(&mut self) {
        self.auto_phrase.buf.clear();
        self.auto_phrase.char_count = 0;
        self.auto_phrase.commit_count = 0;
        self.auto_phrase.overflowed = false;
    }

    fn record_auto_phrase_commit(&mut self, simplified_text: &str) {
        if !self.learning || self.field != Field::Text || self.plain || !is_all_han(simplified_text)
        {
            self.discard_phrase_buffer();
            return;
        }
        if self.auto_phrase.overflowed {
            return;
        }
        let added_chars = simplified_text.chars().count();
        if self.auto_phrase.char_count + added_chars > AUTO_PHRASE_MAX_CHARS {
            self.auto_phrase.buf.clear();
            self.auto_phrase.char_count = 0;
            self.auto_phrase.commit_count = 0;
            self.auto_phrase.overflowed = true;
            return;
        }
        self.auto_phrase.buf.push_str(simplified_text);
        self.auto_phrase.char_count += added_chars;
        self.auto_phrase.commit_count += 1;
    }

    fn has_my_word_simplified(&self, code: &str, simplified_text: &str) -> bool {
        self.store.lookup_exact(code).iter().any(|m| {
            m.my_word
                && (m.text == simplified_text || self.to_simplified(&m.text) == simplified_text)
        })
    }

    fn flush_phrase_buffer(&mut self) {
        let phrase = mem::take(&mut self.auto_phrase.buf);
        let chars = self.auto_phrase.char_count;
        let commits = self.auto_phrase.commit_count;
        let overflowed = self.auto_phrase.overflowed;
        self.auto_phrase.char_count = 0;
        self.auto_phrase.commit_count = 0;
        self.auto_phrase.overflowed = false;

        if overflowed
            || !self.learning
            || self.field != Field::Text
            || self.plain
            || commits < 2
            || !(2..=AUTO_PHRASE_MAX_CHARS).contains(&chars)
            || !is_all_han(&phrase)
        {
            return;
        }
        let code = self.dict.encode_phrase(&phrase);
        if code.len() != 4 || !is_valid_wubi_code(&code) {
            return;
        }
        if self.is_dict_exact_entry(&code, &phrase) || self.has_my_word_simplified(&code, &phrase) {
            return;
        }
        if let Some(pos) = self.auto_phrase.seen_once.iter().position(|p| p == &phrase) {
            self.auto_phrase.seen_once.remove(pos);
            self.store.learn(&code, &phrase, true, Some(&self.dict));
        } else {
            if self.auto_phrase.seen_once.len() >= AUTO_PHRASE_LRU_CAP {
                self.auto_phrase.seen_once.pop_front();
            }
            self.auto_phrase.seen_once.push_back(phrase);
        }
    }

    pub(super) fn is_dict_exact_entry(&self, code: &str, text: &str) -> bool {
        self.dict
            .lookup_exact(code, 256)
            .iter()
            .any(|m| m.text == text)
    }

    fn has_dict_exact_collision(&self, code: &str) -> bool {
        let mut first: Option<&str> = None;
        for m in self.dict.lookup_exact(code, usize::MAX) {
            match first {
                None => first = Some(m.text),
                Some(prev) if prev != m.text => return true,
                Some(_) => {}
            }
        }
        false
    }

    fn trim_context(&mut self) {
        self.context_before = RecentContext::utf8_tail(&self.context_before, MAX_CONTEXT_BYTES);
    }

    fn append_context(&mut self, text: &str) {
        if text.is_empty() || self.field != Field::Text {
            return;
        }
        self.context_before.push_str(text);
        self.trim_context();
    }

    fn has_exact_wubi_match(&self, code: &str) -> bool {
        self.dict.exact_count(code) > 0 || !self.store.lookup_exact(code).is_empty()
    }

    fn unique_exact_wubi_count(&self, code: &str) -> usize {
        let user_matches = self.store.lookup_exact(code);
        let dict_matches = self.dict.lookup_exact(code, usize::MAX);
        if self.traditional {
            let mut seen: HashSet<String> = HashSet::new();
            for text in user_matches
                .iter()
                .map(|m| m.text.as_str())
                .chain(dict_matches.iter().map(|m| m.text))
            {
                seen.insert(self.to_traditional(text));
                if seen.len() >= 2 {
                    return 2;
                }
            }
            seen.len()
        } else {
            let mut my_word_simp: HashSet<String> = HashSet::new();
            for m in user_matches.iter().filter(|m| m.my_word) {
                my_word_simp.insert(self.to_simplified(&m.text));
                if my_word_simp.len() >= 2 {
                    return 2;
                }
            }
            let mut seen: HashSet<&str> = HashSet::new();
            let mut count = my_word_simp.len();
            for text in user_matches
                .iter()
                .filter(|m| !m.my_word)
                .map(|m| m.text.as_str())
                .chain(dict_matches.iter().map(|m| m.text))
            {
                if !my_word_simp.is_empty() && my_word_simp.contains(&self.to_simplified(text)) {
                    continue;
                }
                if seen.insert(text) {
                    count += 1;
                    if count >= 2 {
                        return 2;
                    }
                }
            }
            count
        }
    }

    fn select_character(&mut self, first: bool) {
        self.ensure_candidates(self.highlighted + 1);
        let Some(cand) = usize::try_from(self.highlighted)
            .ok()
            .and_then(|i| self.cands.get(i))
        else {
            return;
        };
        let text = if self.traditional {
            self.to_traditional(&cand.text)
        } else {
            cand.text.clone()
        };
        let picked = if first {
            text.chars().next()
        } else {
            text.chars().next_back()
        };
        let Some(cp) = picked else {
            return;
        };
        let mut buf = [0u8; 4];
        let ch_str = cp.encode_utf8(&mut buf);
        self.commit.push_str(ch_str);
        let simp = self.to_simplified(ch_str);
        self.append_context(&simp);
        self.record_auto_phrase_commit(&simp);
        self.punct.reset_digit_separator();
        self.clear_composition();
    }

    fn handle_punctuation(&mut self, ch: char) -> bool {
        let Some(mapped) = self.punct.map(ch, self.full_width_punct) else {
            return false;
        };
        self.commit.push_str(mapped);
        self.append_context(mapped);
        true
    }
}

impl Engine for WubiEngine {
    fn key(&mut self, k: &Key) -> bool {
        if k.release {
            return false;
        }
        if k.sym == keysym::CAPS_LOCK {
            if (k.mods & (modifier::CTRL | modifier::ALT | modifier::SUPER)) == 0 {
                let next_caps = (k.mods & modifier::LOCK) == 0;
                if !self.caps_lock && next_caps {
                    self.latin_before_caps = self.latin;
                }
                let restore = if self.caps_lock && !next_caps {
                    mem::take(&mut self.latin_before_caps)
                } else {
                    false
                };
                self.caps_lock = next_caps;
                self.set_latin(next_caps || restore);
            }
            return false;
        }
        if is_modifier(k.sym) {
            return false;
        }
        if self.plain || !self.dict.valid() || self.latin {
            return false;
        }
        if (k.mods & modifier::LOCK) != 0 {
            if !self.raw_input.is_empty() {
                let raw = self.raw_input.clone();
                self.commit.push_str(&raw);
                self.append_context(&raw);
                self.clear_composition();
            }
            self.discard_phrase_buffer();
            return false;
        }

        let has_ctrl = (k.mods & modifier::CTRL) != 0;
        let has_alt_or_super = (k.mods & (modifier::ALT | modifier::SUPER)) != 0;
        let has_shift = (k.mods & modifier::SHIFT) != 0;
        if has_alt_or_super {
            if self.raw_input.is_empty()
                && (k.mods & modifier::ALT) != 0
                && k.sym == keysym::BACK_SPACE
            {
                self.context_before.clear();
                self.host_context_known = false;
                self.punct.reset_digit_separator();
            }
            self.discard_phrase_buffer();
            return false;
        }

        // Ctrl+Delete: tombstone highlighted learned Wubi candidate while composing.
        // Never forward Ctrl+Delete to Pinyin fallback so zh_learned.* stays isolated.
        if has_ctrl && k.sym == keysym::DELETE && !self.raw_input.is_empty() {
            self.ensure_candidates(self.highlighted + 1);
            if let Some(c) = usize::try_from(self.highlighted)
                .ok()
                .and_then(|i| self.cands.get(i))
                .cloned()
            {
                if c.pinyin.is_none()
                    && (c.learned || c.dynamic_boosted)
                    && !c.my_word
                    && !c.code.is_empty()
                {
                    self.store.remove_learned(&c.code, &c.text);
                    self.invalidate();
                }
            }
            return true;
        }

        // Ctrl+BackSpace: clear entire composition (or clear live context when idle).
        if has_ctrl && k.sym == keysym::BACK_SPACE {
            self.discard_phrase_buffer();
            if !self.raw_input.is_empty() {
                self.clear_composition();
                return true;
            }
            self.context_before.clear();
            self.host_context_known = false;
            self.punct.reset_digit_separator();
            return false;
        }
        if has_ctrl {
            self.discard_phrase_buffer();
            return false;
        }

        // Lowercase letters (a-z): Wubi 86 roots (a-y), 'z' wildcard, and Pinyin fallback/混输.
        if !has_shift && (b'a' as u32..=b'z' as u32).contains(&k.sym) {
            self.punct.reset_digit_separator();
            let ch = k.sym as u8 as char;

            // 5th-key commit-and-continue (顶屏).
            if !self.force_pinyin_mode
                && self.raw_input.len() >= 4
                && self.cursor_pos == self.raw_input.len()
            {
                let in_z_pinyin_mode = self.pinyin_active()
                    && (is_leading_z_pinyin(&self.raw_input)
                        || is_z_prefixed_pinyin(&self.raw_input));
                if !in_z_pinyin_mode {
                    let pure_exact4 = self.raw_input.len() == 4
                        && is_valid_wubi_code(&self.raw_input)
                        && self.has_exact_wubi_match(&self.raw_input);
                    let pure_wild4 = self.raw_input.len() == 4
                        && is_valid_wubi_pattern(&self.raw_input)
                        && self.raw_input.contains('z');
                    if pure_exact4 || pure_wild4 {
                        self.ensure_candidates(self.highlighted + 1);
                        let pick_idx = usize::try_from(self.highlighted)
                            .ok()
                            .filter(|&i| i < self.cands.len())
                            .or_else(|| self.cands.iter().position(|c| !c.is_from_pinyin()));
                        if let Some(idx) = pick_idx {
                            self.select_at(idx as i32);
                        } else if !self.pinyin_active()
                            || !is_plausible_pinyin_prefix(&self.raw_input)
                        {
                            self.clear_composition();
                        }
                    } else if !self.pinyin_active()
                        || (self.raw_input.len() == 4
                            && !is_plausible_pinyin_prefix(&self.raw_input))
                    {
                        self.clear_composition();
                    }
                }
            }

            // Keep mid-code 4-key edits inside Wubi unless Hybrid mode sees plausible Pinyin.
            let editing_mid_wubi4 = !self.force_pinyin_mode
                && self.raw_input.len() == 4
                && self.cursor_pos < self.raw_input.len()
                && (is_valid_wubi_code(&self.raw_input)
                    || (self.raw_input.contains('z') && is_valid_wubi_pattern(&self.raw_input)));
            if editing_mid_wubi4 {
                let mut next_raw = self.raw_input.clone();
                next_raw.insert(self.cursor_pos, ch);
                let valid_pinyin_edit = self.pinyin_active()
                    && (is_plausible_pinyin_prefix(&next_raw) || is_z_prefixed_pinyin(&next_raw));
                if !valid_pinyin_edit {
                    return true;
                }
            }

            if self.raw_input.len() < MAX_RAW_INPUT {
                self.raw_input.insert(self.cursor_pos, ch);
                self.cursor_pos += 1;
                self.highlighted = 0;
                self.invalidate();
            }

            // 4th-key unique auto-commit (only defer when the 4-letter code is a single
            // canonical Pinyin syllable like `geng`/`wang`, not accidental multi-syllable splits).
            if !self.force_pinyin_mode
                && self.raw_input.len() == 4
                && self.cursor_pos == 4
                && is_valid_wubi_code(&self.raw_input)
            {
                let defer_for_exact_pinyin =
                    self.pinyin_active() && is_single_pinyin_syllable(&self.raw_input);
                if !defer_for_exact_pinyin && self.unique_exact_wubi_count(&self.raw_input) == 1 {
                    self.ensure_candidates(1);
                    if self.cands.first().is_some_and(|c| !c.is_from_pinyin()) {
                        self.select_at(0);
                    }
                }
            }
            return true;
        }

        // Apostrophe syllable separator while in Pinyin fallback mode.
        // Do not steal `'` from exact 4-key Wubi codes or append `'` after an incomplete
        // `z`-prefixed syllable like `zfi`.
        if k.sym == b'\'' as u32
            && !self.raw_input.is_empty()
            && self.pinyin_active()
            && self.cursor_pos > 0
            && self.raw_input.as_bytes()[self.cursor_pos - 1] != b'\''
        {
            let in_z_pinyin_mode =
                is_leading_z_pinyin(&self.raw_input) || is_z_prefixed_pinyin(&self.raw_input);
            let exact_wubi4 = !self.force_pinyin_mode
                && !in_z_pinyin_mode
                && self.raw_input.len() == 4
                && is_valid_wubi_code(&self.raw_input)
                && self.has_exact_wubi_match(&self.raw_input);
            if !exact_wubi4 {
                let mut next_raw = self.raw_input.clone();
                next_raw.insert(self.cursor_pos, '\'');
                let valid_apos = self.force_pinyin_mode
                    || (self.raw_input.len() >= 2
                        && (is_plausible_pinyin_prefix(&next_raw)
                            || is_z_prefixed_pinyin(&next_raw)));
                if valid_apos {
                    if self.raw_input.len() < MAX_RAW_INPUT {
                        self.raw_input = next_raw;
                        self.cursor_pos += 1;
                        self.highlighted = 0;
                        self.invalidate();
                    }
                    return true;
                }
            }
        }

        if !self.raw_input.is_empty() {
            if k.sym == keysym::SPACE {
                self.ensure_candidates(self.highlighted + 1);
                if usize::try_from(self.highlighted)
                    .ok()
                    .is_some_and(|i| i < self.cands.len())
                {
                    self.select_at(self.highlighted);
                } else {
                    self.clear_composition();
                }
                return true;
            }
            if let Some(d) = digit_of(k.sym) {
                let slot = if d == 0 { 9 } else { (d - 1) as i32 };
                if slot < self.page_size {
                    let page_start = self.highlighted / self.page_size * self.page_size;
                    let idx = page_start + slot;
                    self.ensure_candidates(idx + 1);
                    if (idx as usize) < self.cands.len() {
                        self.select_at(idx);
                    }
                }
                return true;
            }
            if k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER {
                let raw = self.raw_input.clone();
                self.commit.push_str(&raw);
                self.append_context(&raw);
                self.punct.reset_digit_separator();
                self.discard_phrase_buffer();
                self.clear_composition();
                return true;
            }
            if k.sym == keysym::ESCAPE {
                self.discard_phrase_buffer();
                self.clear_composition();
                return true;
            }
            if k.sym == keysym::BACK_SPACE {
                if self.cursor_pos > 0 {
                    self.raw_input.remove(self.cursor_pos - 1);
                    self.cursor_pos -= 1;
                    if self.raw_input.is_empty() {
                        self.force_pinyin_mode = false;
                    }
                    self.highlighted = 0;
                    self.invalidate();
                }
                return true;
            }
            if k.sym == keysym::DELETE {
                if self.cursor_pos < self.raw_input.len() {
                    self.raw_input.remove(self.cursor_pos);
                    if self.raw_input.is_empty() {
                        self.force_pinyin_mode = false;
                    }
                    self.highlighted = 0;
                    self.invalidate();
                }
                return true;
            }
            if k.sym == keysym::UP {
                if self.highlighted > 0 {
                    self.highlighted -= 1;
                }
                return true;
            }
            if k.sym == keysym::DOWN {
                self.ensure_candidates(self.highlighted + 2);
                if self.highlighted + 1 < self.cands.len() as i32 {
                    self.highlighted += 1;
                }
                return true;
            }
            if k.sym == keysym::TAB || k.sym == ISO_LEFT_TAB || k.sym == KP_TAB {
                if k.sym == ISO_LEFT_TAB || has_shift {
                    if self.highlighted > 0 {
                        self.highlighted -= 1;
                    }
                } else {
                    self.ensure_candidates(self.highlighted + 2);
                    if self.highlighted + 1 < self.cands.len() as i32 {
                        self.highlighted += 1;
                    }
                }
                return true;
            }
            if k.sym == keysym::PAGE_UP || k.sym == b'-' as u32 {
                self.change_page(false);
                return true;
            }
            if k.sym == keysym::PAGE_DOWN || k.sym == b'=' as u32 {
                self.change_page(true);
                return true;
            }
            if k.sym == keysym::LEFT {
                self.cursor_pos = self.cursor_pos.saturating_sub(1);
                return true;
            }
            if k.sym == keysym::RIGHT {
                if self.cursor_pos < self.raw_input.len() {
                    self.cursor_pos += 1;
                }
                return true;
            }
            if k.sym == keysym::HOME {
                self.cursor_pos = 0;
                return true;
            }
            if k.sym == keysym::END {
                self.cursor_pos = self.raw_input.len();
                return true;
            }
            if k.sym == b'[' as u32 || k.sym == b']' as u32 {
                self.select_character(k.sym == b'[' as u32);
                return true;
            }
            if is_committing_punct(k.sym) {
                self.ensure_candidates(self.highlighted + 1);
                if !self.cands.is_empty() {
                    let idx = self.highlighted.clamp(0, self.cands.len() as i32 - 1);
                    self.select_at(idx);
                } else {
                    self.clear_composition();
                }
                self.flush_phrase_buffer();
                return self.handle_punctuation(k.sym as u8 as char);
            }
            if (b'A' as u32..=b'Z' as u32).contains(&k.sym) {
                self.ensure_candidates(self.highlighted + 1);
                if !self.cands.is_empty() {
                    let idx = self.highlighted.clamp(0, self.cands.len() as i32 - 1);
                    self.select_at(idx);
                } else {
                    let raw = self.raw_input.clone();
                    self.commit.push_str(&raw);
                    self.append_context(&raw);
                    self.clear_composition();
                }
                self.discard_phrase_buffer();
                self.punct.reset_digit_separator();
                return false;
            }
            return false;
        }

        // Not composing: track idle BackSpace/Enter/ASCII and handle full-width Chinese punctuation.
        if !has_shift && k.sym == keysym::BACK_SPACE {
            if let Some(popped) = self.context_before.pop() {
                self.punct.reconcile_after_pop(popped, &self.context_before);
            }
            self.punct.reset_digit_separator();
            self.discard_phrase_buffer();
            return false;
        }
        if k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER {
            self.flush_phrase_buffer();
            self.context_before.clear();
            self.host_context_known = false;
            self.punct.reset_quotes();
            self.punct.reset_digit_separator();
            return false;
        }
        if let Some(d) = digit_of(k.sym) {
            self.discard_phrase_buffer();
            let mut buf = [0u8; 4];
            let s = ((b'0' + d) as char).encode_utf8(&mut buf);
            self.append_context(s);
            self.punct.mark_digit_committed();
            return false;
        }
        if k.sym == keysym::SPACE {
            self.flush_phrase_buffer();
            self.append_context(" ");
            self.punct.reset_digit_separator();
            return false;
        }
        if (0x21..=0x7e).contains(&k.sym) {
            let ch = k.sym as u8 as char;
            if !ch.is_ascii_alphanumeric() {
                self.flush_phrase_buffer();
            } else {
                self.discard_phrase_buffer();
            }
            if self.handle_punctuation(ch) {
                return true;
            }
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            self.append_context(s);
            self.punct.reset_digit_separator();
            return false;
        }
        self.discard_phrase_buffer();
        self.punct.reset_digit_separator();
        false
    }

    fn take_commit(&mut self) -> String {
        mem::take(&mut self.commit)
    }

    fn preedit(&mut self) -> Preedit {
        let mut p = Preedit::default();
        if self.raw_input.is_empty() {
            return p;
        }
        let mut shown = self.raw_input.clone();
        if self.force_pinyin_mode
            || self.raw_input.len() >= 5
            || self.raw_input.contains('\'')
            || (self.pinyin_active()
                && (is_leading_z_pinyin(&self.raw_input) || is_z_prefixed_pinyin(&self.raw_input)))
        {
            self.ensure_candidates(1);
            if !self.pinyin_preedit.is_empty() {
                shown = self.pinyin_preedit.clone();
            }
        }
        let cursor = if self.cursor_pos >= self.raw_input.len() {
            0
        } else {
            let raw_bytes = self.raw_input.as_bytes();
            let mut raw_seen = 0usize;
            let mut pre_off = 0usize;
            let mut chars = shown.chars().peekable();
            while let Some(sc) = chars.next() {
                if raw_seen >= self.cursor_pos {
                    break;
                }
                let rb = raw_bytes[raw_seen];
                if sc == rb as char {
                    raw_seen += 1;
                    pre_off += sc.len_utf8();
                } else if sc == ' ' {
                    pre_off += 1;
                    if rb == b'\'' && chars.peek() != Some(&'\'') {
                        raw_seen += 1;
                    }
                } else if rb == b'\'' {
                    raw_seen += 1;
                    if raw_seen < self.cursor_pos && sc == raw_bytes[raw_seen] as char {
                        raw_seen += 1;
                        pre_off += sc.len_utf8();
                    }
                } else {
                    raw_seen += 1;
                    pre_off += sc.len_utf8();
                }
            }
            pre_off as i32
        };
        p.segments.push(Segment::new(shown, true, true));
        p.cursor = cursor;
        p
    }

    fn aux(&mut self) -> String {
        if self.raw_input == "z" {
            if self.pinyin_active() {
                "z: 万能键 / 拼音".to_owned()
            } else {
                "z: 万能键".to_owned()
            }
        } else {
            String::new()
        }
    }

    fn unfinished(&mut self) -> String {
        self.preedit().text().replace(' ', "")
    }

    fn input(&mut self) -> String {
        self.raw_input.clone()
    }

    fn composing(&mut self) -> bool {
        !self.raw_input.is_empty()
    }

    fn flush(&mut self) {
        self.discard_phrase_buffer();
        if self.raw_input.is_empty() {
            return;
        }
        self.ensure_candidates(1);
        if let Some(first) = self.cands.first().cloned() {
            let out = if self.traditional {
                self.to_traditional(&first.text)
            } else {
                first.text.clone()
            };
            self.commit.push_str(&out);
            let simp = self.to_simplified(&first.text);
            self.append_context(&simp);
        } else {
            let raw = self.raw_input.clone();
            self.commit.push_str(&raw);
            self.append_context(&raw);
        }
        self.clear_composition();
    }

    fn flush_input(&mut self) {
        self.discard_phrase_buffer();
        self.commit.push_str(&self.raw_input);
        self.clear_composition();
    }

    fn clear(&mut self) {
        self.clear_composition();
        self.context_before.clear();
        self.host_context_known = false;
        self.punct.reset_quotes();
        self.punct.reset_digit_separator();
        self.discard_phrase_buffer();
    }

    fn page_size(&mut self) -> i32 {
        self.page_size
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        if self.raw_input.is_empty() || index < 0 {
            return None;
        }
        self.ensure_candidates(index + 1);
        self.cands
            .get(index as usize)
            .map(|c| self.to_public_candidate(c))
    }

    fn highlighted(&mut self) -> i32 {
        if self.raw_input.is_empty() {
            -1
        } else {
            self.highlighted
        }
    }

    fn select_at(&mut self, index: i32) {
        if self.raw_input.is_empty() || index < 0 {
            return;
        }
        self.ensure_candidates(index + 1);
        let Some(cand) = self.cands.get(index as usize).cloned() else {
            return;
        };

        // Check via pinyin_fallback whether picking this Pinyin candidate leaves unconsumed syllables.
        if let Some(ref py) = cand.pinyin {
            if self.pinyin_active() && py.index >= 0 && !py.query.is_empty() {
                self.sync_pinyin_fallback_context();
                let remaining = {
                    let pf = self.pinyin_fallback.as_mut().unwrap();
                    pf.set_field(Field::Text);
                    pf.set_alternate(false);
                    pf.clear();
                    for b in py.query.bytes() {
                        pf.key(&Key::press(b as u32, 0));
                    }
                    pf.settle();
                    pf.select_at(py.index);
                    let mut rem = String::new();
                    if pf.composing() {
                        let pre = pf.preedit();
                        if pre.segments.len() >= 2 {
                            rem.extend(
                                pre.segments
                                    .last()
                                    .unwrap()
                                    .text
                                    .chars()
                                    .filter(|c| c.is_ascii_lowercase() || *c == '\''),
                            );
                        }
                    }
                    pf.clear();
                    let _ = pf.take_commit();
                    let _ = pf.take_edit();
                    rem
                };
                if !remaining.is_empty() && remaining.len() < py.query.len() {
                    let out = if self.traditional {
                        self.to_traditional(&cand.text)
                    } else {
                        cand.text.clone()
                    };
                    self.commit.push_str(&out);
                    let simp = self.to_simplified(&cand.text);
                    self.append_context(&simp);
                    self.record_auto_phrase_commit(&simp);
                    self.punct.reset_digit_separator();
                    self.raw_input = remaining;
                    self.cursor_pos = self.raw_input.len();
                    self.highlighted = 0;
                    self.force_pinyin_mode = true;
                    self.invalidate();
                    return;
                }
            }
        }

        // Learn novel Han phrases not already exact dictionary entries, never copying My words.
        // When opt-in dynamic frequency (`dynamic_freq`) is enabled, also record direct Wubi picks
        // (`cand.pinyin.is_none()`) of static 2..=4 key collision entries (at least 2 distinct
        // static texts; never 1-key 简码) in `wb86_learned.tsv`.
        // Never fall back to `self.raw_input` for Pinyin fallback candidates so a Pinyin spelling
        // can never leak into `wb86_learned.tsv`.
        if self.learning && !cand.my_word && !cand.text.is_empty() && is_all_han(&cand.text) {
            let mut learn_code = cand.code.clone();
            if learn_code.is_empty() && cand.pinyin.is_none() && is_valid_wubi_code(&self.raw_input)
            {
                learn_code = self.raw_input.clone();
            }
            if learn_code.is_empty() {
                learn_code = self.dict.encode_phrase(&cand.text);
            }
            if is_valid_wubi_code(&learn_code)
                && !self.has_my_word_simplified(&learn_code, &cand.text)
            {
                let is_static = self.is_dict_exact_entry(&learn_code, &cand.text);
                let should_learn = !is_static
                    || (self.dynamic_freq
                        && cand.pinyin.is_none()
                        && learn_code.len() >= 2
                        && self.has_dict_exact_collision(&learn_code));
                if should_learn {
                    self.store
                        .learn(&learn_code, &cand.text, true, Some(&self.dict));
                }
            }
        }

        let out = if self.traditional {
            self.to_traditional(&cand.text)
        } else {
            cand.text.clone()
        };
        self.commit.push_str(&out);
        let simp = self.to_simplified(&cand.text);
        self.append_context(&simp);
        self.record_auto_phrase_commit(&simp);
        self.punct.reset_digit_separator();
        self.clear_composition();
    }

    fn highlight_at(&mut self, index: i32) {
        if self.raw_input.is_empty() || index < 0 {
            return;
        }
        self.ensure_candidates(index + 1);
        if (index as usize) < self.cands.len() {
            self.highlighted = index;
        }
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        if self.raw_input.is_empty() || max <= 0 {
            return Vec::new();
        }
        self.ensure_candidates(max);
        self.cands
            .iter()
            .take(max as usize)
            .map(|c| self.to_public_candidate(c))
            .collect()
    }

    fn latin(&mut self) -> bool {
        self.latin
    }

    fn set_latin(&mut self, on: bool) {
        if on {
            self.discard_phrase_buffer();
            if !self.raw_input.is_empty() {
                self.commit.push_str(&self.raw_input);
                self.clear_composition();
            }
        }
        self.latin = on;
        self.punct.reset_digit_separator();
    }

    fn shift_tap_switches(&mut self, sym: u32) -> bool {
        sym != keysym::SHIFT_R
    }

    fn alternate(&mut self) -> bool {
        self.traditional
    }

    fn set_alternate(&mut self, on: bool) {
        if self.traditional != on {
            self.traditional = on;
            self.highlighted = 0;
            self.invalidate();
        }
    }

    fn learn(&mut self, _code: &str, text: &str) {
        if !self.dict.valid() || text.is_empty() {
            return;
        }
        let simp = self.to_simplified(text);
        if !is_all_han(&simp) {
            return;
        }
        self.store.learn("", &simp, self.learning, Some(&self.dict));
        self.invalidate();
    }

    fn to_traditional(&self, s: &str) -> String {
        let out = self.dict.to_traditional(s);
        if let Some(ref pf) = self.pinyin_fallback {
            pf.to_traditional(&out)
        } else {
            out
        }
    }

    fn to_simplified(&self, s: &str) -> String {
        let out = self.dict.to_simplified(s);
        if let Some(ref pf) = self.pinyin_fallback {
            pf.to_simplified(&out)
        } else {
            out
        }
    }

    fn char_readings(&self, cp: char) -> Vec<String> {
        self.pinyin_fallback
            .as_ref()
            .map(|pf| pf.char_readings(cp))
            .unwrap_or_default()
    }

    fn set_field(&mut self, field: Field) {
        self.field = field;
        self.plain = matches!(
            field,
            Field::Password | Field::Plain | Field::Number | Field::Phone
        );
        if matches!(field, Field::Password | Field::Number | Field::Phone) {
            self.clear();
            self.auto_phrase.seen_once.clear();
        } else if self.plain {
            self.clear_composition();
            self.discard_phrase_buffer();
        }
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.set_field(field);
        }
    }

    fn reset_digit_separator(&mut self) {
        self.punct.reset_digit_separator();
    }

    fn set_context(&mut self, before: &str, _after: &str, selection: bool) {
        if before
            .as_bytes()
            .last()
            .is_none_or(|&b| !b.is_ascii_digit())
        {
            self.reset_digit_separator();
        }
        let next = if self.field != Field::Text {
            String::new()
        } else {
            RecentContext::utf8_tail(&self.to_simplified(before), MAX_CONTEXT_BYTES)
        };
        let continuous = !selection
            && !next.is_empty()
            && (next == self.context_before
                || (!self.context_before.is_empty() && self.context_before.ends_with(&next))
                || (!self.host_context_known
                    && !self.context_before.is_empty()
                    && next.ends_with(&self.context_before)));

        if self.field != Field::Text || selection || next.is_empty() {
            self.punct.reset_quotes();
        } else {
            self.punct.reconcile_quotes_from_context(before, continuous);
        }

        if continuous {
            if !self.auto_phrase.buf.is_empty() && !next.ends_with(&self.auto_phrase.buf) {
                self.discard_phrase_buffer();
            }
        } else {
            self.discard_phrase_buffer();
        }

        self.host_context_known = self.field == Field::Text && !next.is_empty();
        if next != self.context_before {
            self.context_before = next;
            self.invalidate();
        }
    }

    fn set_recent_context(&mut self, recent: Option<Arc<RecentContext>>, scope: &str) {
        let same_rc = match (&self.recent, &recent) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same_rc && self.recent_scope == scope {
            return;
        }
        self.recent = recent.clone();
        self.recent_scope = scope.to_owned();
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.set_recent_context(recent, scope);
        }
        self.invalidate();
    }

    fn move_cursor(&mut self, chars: i32) {
        if self.raw_input.is_empty() {
            return;
        }
        self.cursor_pos = usize::try_from(chars)
            .unwrap_or(0)
            .min(self.raw_input.len());
    }

    fn apply_settings(&mut self, s: &Settings, learning: bool) {
        if let Some(t) = s.traditional {
            if self.traditional != t {
                self.traditional = t;
                self.highlighted = 0;
            }
        }
        if let Some(fwp) = s.full_width_punctuation {
            self.full_width_punct = fwp;
        }
        let next_pinyin = s.wubi_pinyin_fallback.unwrap_or(true);
        if self.pinyin_fallback_enabled != next_pinyin {
            self.pinyin_fallback_enabled = next_pinyin;
            self.highlighted = 0;
            if !next_pinyin {
                self.force_pinyin_mode = false;
            }
        }
        let next_dyn = s.wubi_dynamic_freq.unwrap_or(false);
        if self.dynamic_freq != next_dyn {
            self.dynamic_freq = next_dyn;
            self.highlighted = 0;
        }
        self.learning = learning;
        if !learning {
            self.discard_phrase_buffer();
            self.auto_phrase.seen_once.clear();
        }
        self.page_size = s.page_size.clamp(1, 128);
        if let Some(ref mut pf) = self.pinyin_fallback {
            let mut py_settings = s.clone();
            py_settings.traditional = Some(false);
            pf.apply_settings(&py_settings, false);
            pf.set_alternate(false);
        }
        self.invalidate();
    }

    fn forget(&mut self) {
        self.context_before.clear();
        self.host_context_known = false;
        self.discard_phrase_buffer();
        self.auto_phrase.seen_once.clear();
        self.store.forget();
        self.invalidate();
    }

    fn forget_error(&self) -> String {
        self.store.forget_error().to_owned()
    }

    fn reload(&mut self) {
        self.clear();
        self.store.reload(Some(&self.dict));
        if let Some(ref mut pf) = self.pinyin_fallback {
            pf.reload();
        }
    }

    fn deploy(&mut self) {
        self.reload();
    }

    fn save(&mut self) {
        self.store.save();
    }

    fn available(&mut self) -> bool {
        self.dict.valid()
    }
}

/// Constructs a boxed [`WubiEngine`] ready for use as a [`sebtype_core::Engine`].
pub fn make_wubi(paths: WubiPaths) -> Box<dyn Engine> {
    Box::new(WubiEngine::new(paths))
}
