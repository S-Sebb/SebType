//! Chinese Pinyin input engine implementation ([`PinyinEngine`] and [`make_pinyin`]).

mod datetime;
mod punct;

use std::collections::{HashMap, HashSet};
use std::mem;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use sebtype_core::{
    keysym, modifier, Candidate, Engine, Field, Key, Keys, Layout, Preedit, RecentContext, Segment,
    Settings,
};

use self::datetime::date_time_candidates;
use self::punct::PunctuationState;
use crate::dict::{is_han, PinyinDict};
use crate::lattice::{DecodedCandidate, LockedSyllable, NineKeySidebarEntry, PinyinLattice};
use crate::store::UserStore;

/// Configuration for creating a [`PinyinEngine`].
#[derive(Clone, Debug, Default)]
pub struct PinyinPaths {
    /// Path to `zh.dict` (or APK path when `dict_length > 0`).
    pub dict_file: String,
    /// Android direct APK mmap offset.
    pub dict_offset: i64,
    /// `0`: whole file.
    pub dict_length: i64,
    /// Directory for `zh_learned.tsv`, `zh_my_words.tsv`, `zh_user_words.tsv`.
    pub user_dir: String,
    /// Phone Gaussian vs PC ANSI keyboard geometry.
    pub touch: bool,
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
    !c.is_ascii_alphanumeric() && !matches!(c, b'\'' | b'-' | b'=' | b'[' | b']')
}

pub(crate) fn clean_nine_key_return_text(shown: &str, active: &str) -> String {
    let ab = active.as_bytes();
    let mut clean = String::with_capacity(shown.len());
    let mut ai = ab.iter().take_while(|&&b| b == b'\'').count();
    for c in shown.chars().filter(|&c| c != ' ' && c != '\'') {
        clean.push(c);
        if ai < ab.len() {
            ai += 1;
        }
        let had_sep = ai < ab.len() && ab[ai] == b'\'';
        while ai < ab.len() && ab[ai] == b'\'' {
            ai += 1;
        }
        if had_sep && ai < ab.len() {
            clean.push('\'');
        }
    }
    while clean.ends_with('\'') {
        clean.pop();
    }
    clean
}

struct LockedSpan {
    raw_end: usize,
    simplified_text: String,
    canonical_code: String,
}

/// Interactive Chinese Pinyin input engine (QWERTY full/abbr + 9-key T9 + learning + OpenCC).
pub struct PinyinEngine {
    dict: Arc<PinyinDict>,
    lattice: PinyinLattice,
    store: UserStore,

    plain: bool,
    latin: bool,
    caps_lock: bool,
    latin_before_caps: bool,
    traditional: bool,
    full_width_punct: bool,
    emoji: bool,
    learning: bool,
    keys: Keys,
    landscape: bool,
    page_size: i32,

    punct: PunctuationState,

    raw_input: String,
    raw_taps: Vec<Option<(i32, i32)>>,
    locked: Vec<LockedSpan>,
    locked_syls: Vec<LockedSyllable>,
    just_locked_partial: bool,
    cursor_pos: usize,
    highlighted: i32,
    context_before: String,
    last_synced_context: String,
    host_context_known: bool,
    commit: String,

    cands: Vec<DecodedCandidate>,
    sidebar: Vec<NineKeySidebarEntry>,
    cands_built_for: i32,
}

impl PinyinEngine {
    pub fn new(paths: &PinyinPaths) -> Self {
        let mut dict = PinyinDict::new();
        if !paths.dict_file.is_empty() {
            dict.open_file(&paths.dict_file, paths.dict_offset, paths.dict_length);
        }
        Self::from_dict(Arc::new(dict), &paths.user_dir, paths.touch)
    }

    pub fn from_dict(dict: Arc<PinyinDict>, user_dir: &str, touch: bool) -> Self {
        let mut lattice = PinyinLattice::new();
        lattice.init(Arc::clone(&dict), touch);
        let mut store = UserStore::new();
        store.init(user_dir, Some(Arc::clone(&dict)), None);
        Self {
            dict,
            lattice,
            store,
            plain: false,
            latin: false,
            caps_lock: false,
            latin_before_caps: false,
            traditional: false,
            full_width_punct: true,
            emoji: true,
            learning: true,
            keys: Keys::Letters,
            landscape: false,
            page_size: 6,
            punct: PunctuationState::default(),
            raw_input: String::new(),
            raw_taps: Vec::new(),
            locked: Vec::new(),
            locked_syls: Vec::new(),
            just_locked_partial: false,
            cursor_pos: 0,
            highlighted: 0,
            context_before: String::new(),
            last_synced_context: String::new(),
            host_context_known: false,
            commit: String::new(),
            cands: Vec::new(),
            sidebar: Vec::new(),
            cands_built_for: 0,
        }
    }

    #[inline]
    fn is_nine_key_char(b: u8) -> bool {
        (b'2'..=b'9').contains(&b) || b == b'\''
    }

    fn is_nine_key_session(&self) -> bool {
        self.keys == Keys::NineKey && self.raw_input.bytes().all(Self::is_nine_key_char)
    }

    fn active_start(&self) -> usize {
        self.locked.last().map_or(0, |sp| sp.raw_end)
    }

    fn active_input_view(&self) -> &str {
        self.raw_input.get(self.active_start()..).unwrap_or("")
    }

    fn active_taps_view(&self) -> &[Option<(i32, i32)>] {
        debug_assert_eq!(self.raw_taps.len(), self.raw_input.len());
        self.raw_taps.get(self.active_start()..).unwrap_or(&[])
    }

    fn trim_locked_syls_after(&mut self, pos: usize) {
        while self.locked_syls.last().is_some_and(|ls| ls.next_pos > pos) {
            self.locked_syls.pop();
        }
    }

    fn insert_nine_key_separator(&mut self) {
        self.trim_locked_syls_after(self.cursor_pos);
        if self.cursor_pos <= self.active_start()
            || self.raw_input.as_bytes()[self.cursor_pos - 1] == b'\''
        {
            return;
        }
        self.raw_input.insert(self.cursor_pos, '\'');
        self.raw_taps.insert(self.cursor_pos, None);
        if let Some(last) = self.locked_syls.last_mut() {
            if last.next_pos == self.cursor_pos {
                last.next_pos = self.cursor_pos + 1;
            }
        }
        self.cursor_pos += 1;
        self.just_locked_partial = false;
        self.highlighted = 0;
        self.invalidate();
    }

    fn invalidate(&mut self) {
        self.cands.clear();
        self.sidebar.clear();
        self.cands_built_for = 0;
    }

    fn append_context(&mut self, simp: &str) {
        if self.plain || simp.is_empty() {
            return;
        }
        self.context_before.push_str(simp);
        if self.context_before.len() > 64 {
            self.context_before = RecentContext::utf8_tail(&self.context_before, 64);
        }
    }

    fn resolve_prev_word_id(&self) -> u32 {
        if self.plain || !self.dict.valid() {
            return u32::MAX;
        }
        if self.locked.is_empty() {
            return self.dict.resolve_trailing_word_id(&self.context_before);
        }
        let mut ctx = self.context_before.clone();
        for sp in &self.locked {
            ctx.push_str(&sp.simplified_text);
        }
        self.dict.resolve_trailing_word_id(&ctx)
    }

    fn dedup_traditional_cands(&mut self) {
        if !self.traditional || self.cands.len() <= 1 {
            return;
        }
        let mut seen: HashSet<String> = HashSet::with_capacity(self.cands.len());
        let dict = &self.dict;
        self.cands
            .retain(|c| seen.insert(dict.to_traditional(&c.text)));
    }

    fn ensure_candidates(&mut self, want: i32) {
        if !self.composing() || want <= 0 || self.cands_built_for >= want {
            return;
        }
        // Floor at 42 so Chinese::changed() and the initial 32+1 candidate window (plus deferred
        // model items) share a single lattice decode per keystroke.
        let target = want.max((self.page_size * 2).max(42));
        let prev_word_id = self.resolve_prev_word_id();
        if self.is_nine_key_session() {
            let base = self.active_start();
            let raw_len = self.raw_input.len();
            let rel_locked: Vec<LockedSyllable> = self
                .locked_syls
                .iter()
                .filter(|ls| ls.raw_start >= base && ls.raw_end <= raw_len)
                .map(|ls| LockedSyllable {
                    raw_start: ls.raw_start - base,
                    raw_end: ls.raw_end - base,
                    next_pos: ls.next_pos.min(raw_len) - base,
                    syl_id: ls.syl_id,
                    init_id: ls.init_id,
                    text: ls.text.clone(),
                    is_prefix: ls.is_prefix,
                })
                .collect();
            let active = self.active_input_view().to_owned();
            let mut decode_target = if self.traditional {
                target.saturating_add((target / 2).max(24))
            } else {
                target
            };
            let mut res = self.lattice.decode_nine_key(
                &active,
                &rel_locked,
                Some(&self.store),
                decode_target,
                self.emoji,
                prev_word_id,
            );
            let mut exhausted = (res.candidates.len() as i32) < decode_target;
            self.cands = res.candidates;
            self.dedup_traditional_cands();
            if self.traditional && !exhausted && (self.cands.len() as i32) < target {
                decode_target = target.saturating_mul(2).saturating_add(48);
                res = self.lattice.decode_nine_key(
                    &active,
                    &rel_locked,
                    Some(&self.store),
                    decode_target,
                    self.emoji,
                    prev_word_id,
                );
                exhausted = (res.candidates.len() as i32) < decode_target;
                self.cands = res.candidates;
                self.dedup_traditional_cands();
            }
            for e in &mut res.sidebar {
                e.raw_start += base;
                e.raw_end += base;
                e.next_pos += base;
            }
            self.sidebar = res.sidebar;
            self.cands_built_for = if exhausted {
                i32::MAX
            } else {
                target.min(self.cands.len() as i32)
            };
            return;
        }
        self.sidebar.clear();
        let active = self.active_input_view().to_owned();
        let active_taps = self.active_taps_view().to_vec();
        let mut decode_target = if self.traditional {
            target.saturating_add((target / 2).max(24))
        } else {
            target
        };
        self.cands = self.lattice.decode_with_taps(
            &active,
            &active_taps,
            Some(&self.store),
            decode_target,
            self.emoji,
            prev_word_id,
        );
        let mut exhausted = (self.cands.len() as i32) < decode_target;
        self.dedup_traditional_cands();
        if self.traditional && !exhausted && (self.cands.len() as i32) < target {
            decode_target = target.saturating_mul(2).saturating_add(48);
            self.cands = self.lattice.decode_with_taps(
                &active,
                &active_taps,
                Some(&self.store),
                decode_target,
                self.emoji,
                prev_word_id,
            );
            exhausted = (self.cands.len() as i32) < decode_target;
            self.dedup_traditional_cands();
        }

        if self.locked.is_empty() {
            let dt = date_time_candidates(&active);
            if !dt.is_empty() {
                let insert_base = usize::from(self.cands.first().is_some_and(|c| c.exact_full));
                for (at, s) in (insert_base.min(self.cands.len())..).zip(dt) {
                    self.cands.insert(
                        at,
                        DecodedCandidate {
                            text: s,
                            preedit: active.clone(),
                            raw_end: active.len(),
                            ..Default::default()
                        },
                    );
                }
            }
        }
        self.cands_built_for = if exhausted {
            i32::MAX
        } else {
            target.min(self.cands.len() as i32)
        };
    }

    fn to_public_candidate(&self, c: &DecodedCandidate, is_first: bool) -> Candidate {
        Candidate {
            text: if self.traditional {
                self.dict.to_traditional(&c.text)
            } else {
                c.text.clone()
            },
            comment: c.comment.clone(),
            learned: is_first && c.learned,
            sentence: c.sentence,
            partial: c.raw_end < self.active_input_view().len(),
        }
    }

    fn preedit_with_candidate(&mut self, index: i32) -> Preedit {
        let mut p = Preedit::default();
        if !self.composing() {
            return p;
        }
        let mut locked_text: String = self
            .locked
            .iter()
            .map(|sp| sp.simplified_text.as_str())
            .collect();
        if self.traditional && !locked_text.is_empty() {
            locked_text = self.dict.to_traditional(&locked_text);
        }
        if !locked_text.is_empty() {
            p.segments
                .push(Segment::new(locked_text.clone(), true, false));
        }

        let active = self.active_input_view().to_owned();
        let mut shown = active.clone();
        if !active.is_empty() {
            let want = if index >= 0 { index + 1 } else { 1 };
            self.ensure_candidates(want);
            let picked = usize::try_from(index)
                .ok()
                .and_then(|i| self.cands.get(i))
                .filter(|c| !c.preedit.is_empty() && c.raw_end == active.len())
                .or_else(|| {
                    self.cands
                        .first()
                        .filter(|c| !c.preedit.is_empty() && c.raw_end == active.len())
                });
            if let Some(c) = picked {
                shown = c.preedit.clone();
            }
            if self.is_nine_key_session()
                && active.ends_with('\'')
                && !shown.is_empty()
                && !shown.ends_with('\'')
            {
                shown.push('\'');
            }
            p.segments.push(Segment::new(shown.clone(), true, true));
        }

        if self.cursor_pos >= self.raw_input.len() {
            p.cursor = 0;
        } else {
            let target_raw = self.cursor_pos.saturating_sub(self.active_start());
            let active_b = active.as_bytes();
            let target_units = active_b
                .iter()
                .take(target_raw)
                .filter(|&&b| b != b'\'')
                .count();
            let shown_b = shown.as_bytes();
            let mut seen_units = 0usize;
            let mut pre_off = 0usize;
            while pre_off < shown_b.len() && seen_units < target_units {
                if shown_b[pre_off] != b' ' && shown_b[pre_off] != b'\'' {
                    seen_units += 1;
                }
                pre_off += 1;
            }
            if target_raw > 0 && active_b.get(target_raw - 1) == Some(&b'\'') {
                while pre_off < shown_b.len()
                    && (shown_b[pre_off] == b' ' || shown_b[pre_off] == b'\'')
                {
                    pre_off += 1;
                }
            }
            p.cursor = (locked_text.len() + pre_off) as i32;
        }
        p
    }

    fn select_character(&mut self, first: bool) {
        self.ensure_candidates(self.highlighted + 1);
        let Some(cand) = usize::try_from(self.highlighted)
            .ok()
            .and_then(|i| self.cands.get(i))
        else {
            return;
        };
        if cand.raw_end < self.active_input_view().len()
            || (cand.sentence && cand.text.chars().count() > 4)
        {
            return;
        }
        let prefix_simp: String = self
            .locked
            .iter()
            .map(|sp| sp.simplified_text.as_str())
            .collect();
        let cand_text = cand.text.clone();
        let pick_char = |s: &str| {
            if first {
                s.chars().next()
            } else {
                s.chars().next_back()
            }
        };
        if let Some(ch) = pick_char(&cand_text) {
            let mut ctx_add = prefix_simp.clone();
            ctx_add.push(ch);
            self.append_context(&ctx_add);
        }
        let prefix = if self.traditional && !prefix_simp.is_empty() {
            self.dict.to_traditional(&prefix_simp)
        } else {
            prefix_simp
        };
        let text = if self.traditional {
            self.dict.to_traditional(&cand_text)
        } else {
            cand_text
        };
        let Some(ch) = pick_char(&text) else {
            return;
        };
        self.commit.push_str(&prefix);
        self.commit.push(ch);
        self.clear();
    }

    fn move_cursor_step(&mut self, right: bool, by_syllable: bool) {
        self.just_locked_partial = false;
        let min_pos = self.active_start();
        let max_pos = self.raw_input.len();
        if !by_syllable {
            if right && self.cursor_pos < max_pos {
                self.cursor_pos += 1;
            } else if !right && self.cursor_pos > min_pos {
                self.cursor_pos -= 1;
            }
            return;
        }
        self.ensure_candidates(1);
        let mut stops = vec![min_pos];
        if let Some(first) = self.cands.first().filter(|c| !c.preedit.is_empty()) {
            let mut cur = min_pos;
            let raw_b = self.raw_input.as_bytes();
            for tok in first.preedit.split([' ', '\'']).filter(|t| !t.is_empty()) {
                cur = max_pos.min(cur + tok.len());
                while cur < max_pos && raw_b[cur] == b'\'' {
                    cur += 1;
                }
                if cur > *stops.last().unwrap() {
                    stops.push(cur);
                }
            }
        }
        if *stops.last().unwrap() < max_pos {
            stops.push(max_pos);
        }
        if right {
            if let Some(p) = stops.into_iter().find(|&p| p > self.cursor_pos) {
                self.cursor_pos = p;
            }
        } else if let Some(p) = stops.into_iter().rev().find(|&p| p < self.cursor_pos) {
            self.cursor_pos = p;
        }
    }

    fn handle_punctuation(&mut self, ch: u8) -> bool {
        let Some(out) = self.punct.map(ch, self.full_width_punct) else {
            return false;
        };
        self.commit.push_str(out.text);
        if out.append_context {
            self.append_context(out.text);
        }
        true
    }
}

impl Engine for PinyinEngine {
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
        if self.plain || !self.dict.valid() || self.latin {
            return false;
        }
        if (k.mods & modifier::LOCK) != 0 {
            if self.composing() {
                self.commit.push_str(&self.raw_input);
                self.clear();
            }
            self.context_before.clear();
            return false;
        }

        let has_ctrl = (k.mods & modifier::CTRL) != 0;
        let has_alt_or_super = (k.mods & (modifier::ALT | modifier::SUPER)) != 0;
        let has_shift = (k.mods & modifier::SHIFT) != 0;

        if has_alt_or_super {
            return false;
        }

        // Ctrl+Delete: tombstone highlighted learned candidate while composing.
        if has_ctrl && k.sym == keysym::DELETE && self.composing() {
            self.ensure_candidates(self.highlighted + 1);
            if let Some(c) = usize::try_from(self.highlighted)
                .ok()
                .and_then(|i| self.cands.get(i))
                .cloned()
            {
                if c.learned && !c.canonical_code.is_empty() {
                    self.store.remove_learned(&c.canonical_code, &c.text);
                    self.invalidate();
                }
            }
            return true;
        }
        // Ctrl+BackSpace: clear entire composition.
        if has_ctrl && k.sym == keysym::BACK_SPACE && self.composing() {
            self.clear();
            return true;
        }
        if has_ctrl {
            return false;
        }

        // 9-key (T9 / 九宫格) digit keys 2..=9 and syllable separator key 1.
        if self.keys == Keys::NineKey && !has_shift {
            if let Some(d) = digit_of(k.sym) {
                if (2..=9).contains(&d) {
                    if self.composing() && !self.is_nine_key_session() {
                        let h = self.highlighted;
                        self.select_at(h);
                        if self.composing() {
                            self.flush();
                        }
                    }
                    self.punct.reset_digit_separator();
                    self.trim_locked_syls_after(self.cursor_pos);
                    self.raw_input.insert(self.cursor_pos, (b'0' + d) as char);
                    self.raw_taps.insert(self.cursor_pos, None);
                    self.cursor_pos += 1;
                    self.just_locked_partial = false;
                    self.highlighted = 0;
                    self.invalidate();
                    return true;
                } else if d == 1 && self.composing() && self.is_nine_key_session() {
                    self.insert_nine_key_separator();
                    return true;
                } else if d == 0 && self.composing() && self.is_nine_key_session() {
                    return true;
                }
            }
        }

        // Lowercase pinyin letters (a-z).
        if !has_shift && (b'a' as u32..=b'z' as u32).contains(&k.sym) {
            if self.composing() && self.is_nine_key_session() {
                let h = self.highlighted;
                self.select_at(h);
                if self.composing() {
                    self.flush();
                }
            }
            self.punct.reset_digit_separator();
            let tap = (k.x >= 0 && k.y >= 0).then_some((k.x, k.y));
            self.raw_input.insert(self.cursor_pos, k.sym as u8 as char);
            self.raw_taps.insert(self.cursor_pos, tap);
            self.cursor_pos += 1;
            self.just_locked_partial = false;
            self.highlighted = 0;
            self.invalidate();
            return true;
        }

        // Syllable separator apostrophe while composing.
        if k.sym == b'\'' as u32 && self.composing() {
            if self.is_nine_key_session() {
                self.insert_nine_key_separator();
            } else if self.cursor_pos > self.active_start()
                && self.raw_input.as_bytes()[self.cursor_pos - 1] != b'\''
            {
                self.raw_input.insert(self.cursor_pos, '\'');
                self.raw_taps.insert(self.cursor_pos, None);
                self.cursor_pos += 1;
                self.just_locked_partial = false;
                self.highlighted = 0;
                self.invalidate();
            }
            return true;
        }

        // Editing & navigation keys while composing.
        if self.composing() {
            if k.sym == keysym::SPACE {
                let h = self.highlighted;
                self.select_at(h);
                return true;
            }
            if !self.is_nine_key_session() {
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
            }
            if k.sym == keysym::RETURN || k.sym == keysym::KP_ENTER {
                let mut out: String = self
                    .locked
                    .iter()
                    .map(|sp| sp.simplified_text.as_str())
                    .collect();
                if self.traditional && !out.is_empty() {
                    out = self.dict.to_traditional(&out);
                }
                let active = self.active_input_view().to_owned();
                if self.is_nine_key_session() {
                    if !active.is_empty() {
                        self.ensure_candidates(1);
                        let shown = self
                            .cands
                            .first()
                            .filter(|c| !c.preedit.is_empty() && c.raw_end == active.len())
                            .map_or_else(|| active.clone(), |c| c.preedit.clone());
                        out.push_str(&clean_nine_key_return_text(&shown, &active));
                    }
                } else {
                    out.push_str(&active);
                }
                self.commit.push_str(&out);
                self.append_context(&out);
                self.punct.reset_digit_separator();
                self.clear();
                return true;
            }
            if k.sym == keysym::ESCAPE {
                self.clear();
                return true;
            }
            if k.sym == keysym::BACK_SPACE {
                let undo_partial = self.just_locked_partial && !self.locked.is_empty();
                self.just_locked_partial = false;
                if self
                    .locked_syls
                    .last()
                    .is_some_and(|last| self.cursor_pos == last.next_pos)
                {
                    let last = self.locked_syls.last().unwrap();
                    if self.cursor_pos > last.raw_end
                        && self.raw_input.as_bytes()[self.cursor_pos - 1] == b'\''
                    {
                        self.raw_input.remove(self.cursor_pos - 1);
                        self.raw_taps.remove(self.cursor_pos - 1);
                        self.cursor_pos -= 1;
                        self.locked_syls.last_mut().unwrap().next_pos = self.cursor_pos;
                    } else {
                        self.locked_syls.pop();
                    }
                    self.highlighted = 0;
                    self.invalidate();
                } else if undo_partial {
                    self.locked.pop();
                    self.cursor_pos = self.raw_input.len();
                    self.highlighted = 0;
                    self.invalidate();
                } else if self.cursor_pos > self.active_start() {
                    self.raw_input.remove(self.cursor_pos - 1);
                    self.raw_taps.remove(self.cursor_pos - 1);
                    self.cursor_pos -= 1;
                    while self
                        .locked_syls
                        .last()
                        .is_some_and(|ls| ls.raw_end > self.cursor_pos)
                    {
                        self.locked_syls.pop();
                    }
                    if let Some(last) = self.locked_syls.last_mut() {
                        if last.next_pos > self.cursor_pos {
                            last.next_pos = self.cursor_pos;
                        }
                    }
                    self.highlighted = 0;
                    self.invalidate();
                } else if !self.locked.is_empty() {
                    self.locked.pop();
                    self.cursor_pos = self.cursor_pos.max(self.active_start());
                    self.highlighted = 0;
                    self.invalidate();
                }
                return true;
            }
            if k.sym == keysym::DELETE {
                self.just_locked_partial = false;
                if self.cursor_pos < self.raw_input.len() {
                    self.trim_locked_syls_after(self.cursor_pos);
                    self.raw_input.remove(self.cursor_pos);
                    self.raw_taps.remove(self.cursor_pos);
                    self.highlighted = 0;
                    self.invalidate();
                }
                return true;
            }
            if k.sym == keysym::UP {
                self.just_locked_partial = false;
                if self.highlighted > 0 {
                    self.highlighted -= 1;
                }
                return true;
            }
            if k.sym == keysym::DOWN {
                self.just_locked_partial = false;
                self.ensure_candidates(self.highlighted + 2);
                if ((self.highlighted + 1) as usize) < self.cands.len() {
                    self.highlighted += 1;
                }
                return true;
            }
            if k.sym == keysym::PAGE_UP || k.sym == b'-' as u32 {
                self.just_locked_partial = false;
                self.change_page(false);
                return true;
            }
            if k.sym == keysym::PAGE_DOWN || k.sym == b'=' as u32 {
                self.just_locked_partial = false;
                self.change_page(true);
                return true;
            }
            if k.sym == keysym::LEFT {
                self.move_cursor_step(false, has_shift);
                return true;
            }
            if k.sym == keysym::RIGHT {
                self.move_cursor_step(true, has_shift);
                return true;
            }
            if k.sym == keysym::HOME {
                self.just_locked_partial = false;
                self.cursor_pos = self.active_start();
                return true;
            }
            if k.sym == keysym::END {
                self.just_locked_partial = false;
                self.cursor_pos = self.raw_input.len();
                return true;
            }
            if k.sym == b'[' as u32 || k.sym == b']' as u32 {
                self.select_character(k.sym == b'[' as u32);
                return true;
            }
            if is_committing_punct(k.sym) {
                let h = self.highlighted;
                self.select_at(h);
                if self.composing() {
                    self.flush();
                }
                return self.handle_punctuation(k.sym as u8);
            }
            if (b'A' as u32..=b'Z' as u32).contains(&k.sym) {
                let h = self.highlighted;
                self.select_at(h);
                if self.composing() {
                    self.flush();
                }
                self.punct.reset_digit_separator();
                return false;
            }
            return false;
        }

        // Not composing.
        if digit_of(k.sym).is_some() {
            self.punct.mark_digit_committed();
            self.context_before.clear();
            return false;
        }
        if (0x21..=0x7e).contains(&k.sym) {
            if self.handle_punctuation(k.sym as u8) {
                return true;
            }
            self.punct.reset_digit_separator();
            self.context_before.clear();
            return false;
        }
        if k.sym == keysym::BACK_SPACE {
            let popped = self.context_before.chars().next_back();
            RecentContext::pop_last_utf8_char(&mut self.context_before);
            if let Some(ch) = popped {
                self.punct.reconcile_after_pop(ch, &self.context_before);
            }
            if self
                .context_before
                .as_bytes()
                .last()
                .is_some_and(|&b| b.is_ascii_digit())
            {
                self.punct.mark_digit_committed();
            } else {
                self.punct.reset_digit_separator();
            }
            return false;
        }
        if matches!(k.sym, keysym::RETURN | keysym::KP_ENTER) {
            self.context_before.clear();
            self.host_context_known = false;
            self.punct.reset_quotes();
            self.punct.reset_digit_separator();
            return false;
        }
        if matches!(
            k.sym,
            keysym::SPACE | keysym::LEFT | keysym::RIGHT | keysym::UP | keysym::DOWN
        ) {
            self.context_before.clear();
        }
        self.punct.reset_digit_separator();
        false
    }

    fn take_commit(&mut self) -> String {
        mem::take(&mut self.commit)
    }

    fn preedit(&mut self) -> Preedit {
        self.preedit_with_candidate(0)
    }

    fn preedit_for(&mut self, index: i32) -> Preedit {
        self.preedit_with_candidate(index)
    }

    fn unfinished(&mut self) -> String {
        self.preedit().text().replace(' ', "")
    }

    fn input(&mut self) -> String {
        self.raw_input.clone()
    }

    fn active_input(&mut self) -> String {
        self.active_input_view().to_owned()
    }

    fn composing(&mut self) -> bool {
        !self.raw_input.is_empty()
    }

    fn flush(&mut self) {
        if !self.composing() {
            return;
        }
        let mut out: String = self
            .locked
            .iter()
            .map(|sp| sp.simplified_text.as_str())
            .collect();
        let active = self.active_input_view().to_owned();
        if !active.is_empty() {
            self.ensure_candidates(1);
            if let Some(first) = self.cands.first() {
                out.push_str(&first.text);
            } else {
                out.push_str(&active);
            }
        }
        self.append_context(&out);
        if self.traditional {
            out = self.dict.to_traditional(&out);
        }
        self.commit.push_str(&out);
        self.clear();
    }

    fn flush_input(&mut self) {
        self.commit.push_str(&self.raw_input);
        self.context_before.clear();
        self.clear();
    }

    fn clear(&mut self) {
        self.raw_input.clear();
        self.raw_taps.clear();
        self.locked.clear();
        self.locked_syls.clear();
        self.just_locked_partial = false;
        self.cursor_pos = 0;
        self.highlighted = 0;
        self.invalidate();
    }

    fn page_size(&mut self) -> i32 {
        self.page_size
    }

    fn candidate_at(&mut self, index: i32) -> Option<Candidate> {
        if !self.composing() || index < 0 {
            return None;
        }
        self.ensure_candidates(index + 1);
        self.cands
            .get(index as usize)
            .map(|c| self.to_public_candidate(c, index == 0))
    }

    fn highlighted(&mut self) -> i32 {
        if self.composing() {
            self.highlighted
        } else {
            -1
        }
    }

    fn select_at(&mut self, index: i32) {
        if !self.composing() || index < 0 {
            return;
        }
        self.ensure_candidates(index + 1);
        let Some(cand) = self.cands.get(index as usize).cloned() else {
            return;
        };
        let active_st = self.active_start();
        let new_end = active_st + cand.raw_end;

        if new_end < self.raw_input.len() {
            self.locked.push(LockedSpan {
                raw_end: new_end,
                simplified_text: cand.text,
                canonical_code: cand.canonical_code,
            });
            self.locked_syls.retain(|ls| ls.raw_start >= new_end);
            let raw_b = self.raw_input.as_bytes();
            let mut expected_start = new_end;
            while expected_start < raw_b.len() && raw_b[expected_start] == b'\'' {
                expected_start += 1;
            }
            if self
                .locked_syls
                .first()
                .is_some_and(|first| first.raw_start != expected_start)
            {
                self.locked_syls.clear();
            }
            if self.cursor_pos < new_end {
                self.cursor_pos = new_end;
            }
            self.just_locked_partial = true;
            self.highlighted = 0;
            self.invalidate();
            return;
        }

        // Full composition commit.
        let mut full_simp = String::new();
        let mut full_code = String::new();
        for sp in &self.locked {
            full_simp.push_str(&sp.simplified_text);
            if !sp.canonical_code.is_empty() {
                if !full_code.is_empty() {
                    full_code.push(' ');
                }
                full_code.push_str(&sp.canonical_code);
            }
        }
        full_simp.push_str(&cand.text);
        if !cand.canonical_code.is_empty() {
            if !full_code.is_empty() {
                full_code.push(' ');
            }
            full_code.push_str(&cand.canonical_code);
        }

        if self.learning {
            let mut learned_spans: HashSet<(String, String)> = HashSet::new();
            let mut learn_han = |store: &mut UserStore,
                                 code: &str,
                                 text: &str,
                                 min_chars: usize| {
                if code.is_empty() || text.is_empty() {
                    return;
                }
                let mut count = 0usize;
                for ch in text.chars() {
                    if !is_han(ch) {
                        return;
                    }
                    count += 1;
                }
                if count >= min_chars && learned_spans.insert((code.to_owned(), text.to_owned())) {
                    store.learn(code, text, true);
                }
            };
            learn_han(&mut self.store, &full_code, &full_simp, 1);
            if !self.locked.is_empty() {
                for sp in &self.locked {
                    if sp.simplified_text != full_simp {
                        learn_han(&mut self.store, &sp.canonical_code, &sp.simplified_text, 2);
                    }
                }
                if cand.text != full_simp && (!cand.sentence || index > 0) {
                    learn_han(&mut self.store, &cand.canonical_code, &cand.text, 2);
                }
            }
        }

        if cand.exact_full && !cand.has_slip && !cand.has_passthrough && !self.is_nine_key_session()
        {
            let active_raw = &self.raw_input[active_st..];
            let active_taps = &self.raw_taps[active_st..];
            self.lattice
                .observe_clean_commit_taps(active_raw, active_taps);
        }

        let committed = if self.traditional {
            self.dict.to_traditional(&full_simp)
        } else {
            full_simp.clone()
        };
        self.commit.push_str(&committed);
        self.append_context(&full_simp);
        self.punct.reset_digit_separator();
        self.clear();
    }

    fn highlight_at(&mut self, index: i32) {
        if !self.composing() || index < 0 {
            return;
        }
        self.ensure_candidates(index + 1);
        if (index as usize) < self.cands.len() {
            self.highlighted = index;
        }
    }

    fn candidates(&mut self, max: i32) -> Vec<Candidate> {
        if !self.composing() || max <= 0 {
            return Vec::new();
        }
        self.ensure_candidates(max);
        self.cands
            .iter()
            .take(max as usize)
            .enumerate()
            .map(|(i, c)| self.to_public_candidate(c, i == 0))
            .collect()
    }

    fn latin(&mut self) -> bool {
        self.latin
    }

    fn set_latin(&mut self, on: bool) {
        if on && self.composing() {
            self.commit.push_str(&self.raw_input);
            self.clear();
        }
        if on {
            self.context_before.clear();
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

    fn corrects(&mut self) -> bool {
        self.dict.valid() && !self.is_nine_key_session()
    }

    fn corrections(&mut self, letters: &str, max: i32) -> Vec<Candidate> {
        if !self.dict.valid() || letters.is_empty() || max <= 0 {
            return Vec::new();
        }
        let taps = if letters == self.active_input_view() {
            self.active_taps_view()
        } else {
            &[]
        };
        let prev_word_id = self.resolve_prev_word_id();
        self.lattice
            .decode_corrections_with_context(letters, taps, Some(&self.store), prev_word_id, max)
            .into_iter()
            .map(|c| Candidate {
                text: c.text,
                comment: c.comment,
                learned: c.learned,
                sentence: c.sentence,
                partial: false,
            })
            .collect()
    }

    fn learn(&mut self, code: &str, text: &str) {
        if !self.dict.valid() || code.is_empty() || text.is_empty() || !text.chars().all(is_han) {
            return;
        }
        self.store.learn(code, text, self.learning);
        self.invalidate();
    }

    fn to_traditional(&self, s: &str) -> String {
        self.dict.to_traditional(s)
    }

    fn to_simplified(&self, s: &str) -> String {
        self.dict.to_simplified(s)
    }

    fn char_readings(&self, cp: char) -> Vec<String> {
        self.dict.char_readings(cp)
    }

    fn fuzzy_pinyin(&self) -> u16 {
        self.lattice.fuzzy_mask()
    }

    fn set_field(&mut self, field: Field) {
        self.plain = matches!(
            field,
            Field::Password | Field::Plain | Field::Number | Field::Phone
        );
        if self.plain {
            self.context_before.clear();
            self.last_synced_context.clear();
            self.host_context_known = false;
            self.punct.reset_quotes();
            self.punct.reset_digit_separator();
            self.clear();
        }
    }

    fn reset_digit_separator(&mut self) {
        self.punct.reset_digit_separator();
    }

    fn set_context(&mut self, before: &str, _after: &str, selection: bool) {
        let next = if self.plain || !self.dict.valid() {
            String::new()
        } else {
            self.dict
                .to_simplified(&RecentContext::utf8_tail(before, 64))
        };
        let continuous = !selection
            && !next.is_empty()
            && (next == self.context_before
                || (!self.context_before.is_empty() && self.context_before.ends_with(&next))
                || (!self.host_context_known
                    && !self.context_before.is_empty()
                    && next.ends_with(&self.context_before)));
        if self.plain || selection || next.is_empty() {
            self.punct.reset_quotes();
        } else {
            self.punct.reconcile_quotes_from_context(before, continuous);
        }
        self.host_context_known = !self.plain && !next.is_empty();
        if next != self.last_synced_context
            && next.as_bytes().last().is_some_and(|&b| b.is_ascii_digit())
        {
            self.punct.mark_digit_committed();
        }
        self.last_synced_context = next.clone();
        if next != self.context_before {
            self.context_before = next;
            self.invalidate();
        }
    }

    fn set_keys(&mut self, keys: Keys, landscape: bool) {
        let was_nine = self.keys == Keys::NineKey;
        let now_nine = keys == Keys::NineKey;
        if self.landscape != landscape {
            self.landscape = landscape;
            self.lattice.reset_touch_bias();
            self.raw_taps.fill(None);
            if self.composing() {
                self.invalidate();
            }
        }
        self.keys = keys;
        if was_nine != now_nine && self.composing() {
            self.clear();
        }
    }

    fn set_layout(&mut self, layout: &Layout) {
        if self.lattice.set_layout(layout) {
            self.raw_taps.fill(None);
            if self.composing() {
                self.invalidate();
            }
        }
    }

    fn syllable_prefixes(&mut self) -> Vec<String> {
        if !self.composing() || !self.is_nine_key_session() {
            return Vec::new();
        }
        self.ensure_candidates(1);
        self.sidebar.iter().map(|e| e.text.clone()).collect()
    }

    fn select_syllable_prefix(&mut self, index: i32) -> bool {
        if !self.composing() || !self.is_nine_key_session() || index < 0 {
            return false;
        }
        self.ensure_candidates(1);
        let Some(e) = self.sidebar.get(index as usize).cloned() else {
            return false;
        };
        let next = LockedSyllable {
            raw_start: e.raw_start,
            raw_end: e.raw_end,
            next_pos: e.next_pos,
            syl_id: e.syl_id,
            init_id: e.init_id,
            text: e.text,
            is_prefix: e.is_prefix,
        };
        if let Some(last) = self.locked_syls.last_mut() {
            if last.is_prefix && next.raw_start == last.raw_start {
                *last = next;
            } else {
                self.locked_syls.push(next);
            }
        } else {
            self.locked_syls.push(next);
        }
        if self.cursor_pos < e.next_pos {
            self.cursor_pos = e.next_pos;
        }
        self.just_locked_partial = false;
        self.highlighted = 0;
        self.invalidate();
        true
    }

    fn move_cursor(&mut self, chars: i32) {
        if !self.composing() {
            return;
        }
        self.just_locked_partial = false;
        let min_pos = self.active_start();
        self.cursor_pos = usize::try_from(chars)
            .map_or(min_pos, |c| min_pos.saturating_add(c))
            .clamp(min_pos, self.raw_input.len());
    }

    fn apply_settings(&mut self, s: &Settings, learning: bool) {
        let mut dirty = false;
        if let Some(t) = s.traditional {
            if t != self.traditional {
                self.traditional = t;
                self.highlighted = 0;
                dirty = true;
            }
        }
        if let Some(fwp) = s.full_width_punctuation {
            self.full_width_punct = fwp;
        }
        if let Some(em) = s.emoji {
            if em != self.emoji {
                self.emoji = em;
                dirty = true;
            }
        }
        self.learning = learning;
        self.page_size = s.page_size.clamp(1, 128);
        if self.lattice.fuzzy_mask() != s.fuzzy_pinyin {
            self.lattice.set_fuzzy_mask(s.fuzzy_pinyin);
            dirty = true;
        }
        if dirty {
            self.invalidate();
        }
    }

    fn forget(&mut self) {
        self.store.forget();
        self.context_before.clear();
        self.last_synced_context.clear();
        self.lattice.reset_touch_bias();
        self.invalidate();
    }

    fn forget_error(&self) -> String {
        self.store.forget_error().to_owned()
    }

    fn reload(&mut self) {
        self.clear();
        self.context_before.clear();
        self.lattice.reset_touch_bias();
        self.store.reload();
    }

    fn deploy(&mut self) {
        self.reload();
    }

    fn save(&mut self) {
        self.store.save();
    }

    fn trim(&mut self) {
        if !self.composing() {
            self.cands.clear();
            self.cands.shrink_to_fit();
            self.sidebar.clear();
            self.sidebar.shrink_to_fit();
            self.cands_built_for = 0;
        }
    }

    fn available(&mut self) -> bool {
        self.dict.valid()
    }
}

fn engine_dict_registry() -> &'static Mutex<HashMap<usize, Weak<PinyinDict>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<usize, Weak<PinyinDict>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn lookup_engine_dict(engine_ptr: usize) -> Option<Arc<PinyinDict>> {
    let reg = engine_dict_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.get(&engine_ptr).and_then(Weak::upgrade)
}

impl Drop for PinyinEngine {
    fn drop(&mut self) {
        let ptr = (self as *const Self) as usize;
        if let Ok(mut reg) = engine_dict_registry().lock() {
            reg.remove(&ptr);
        }
    }
}

/// Constructs a boxed [`PinyinEngine`] ready for use as a [`sebtype_core::Engine`].
pub fn make_pinyin(paths: &PinyinPaths) -> Box<dyn Engine> {
    let boxed = Box::new(PinyinEngine::new(paths));
    let ptr = (&*boxed as *const PinyinEngine) as usize;
    engine_dict_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(ptr, Arc::downgrade(&boxed.dict));
    boxed
}

/// Constructs a boxed [`PinyinEngine`] sharing a pre-loaded [`PinyinDict`] in RAM.
pub fn make_pinyin_from_dict(
    dict: Arc<PinyinDict>,
    user_dir: &str,
    touch: bool,
) -> Box<dyn Engine> {
    let boxed = Box::new(PinyinEngine::from_dict(dict, user_dir, touch));
    let ptr = (&*boxed as *const PinyinEngine) as usize;
    engine_dict_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(ptr, Arc::downgrade(&boxed.dict));
    boxed
}
