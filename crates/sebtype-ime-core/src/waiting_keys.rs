//! Serial input dispatcher state machine (`WaitingKeys.kt`), language/case/end-typing rules,
//! and 9-key multi-tap literal character cycler (`NineKeyMultiTap`).

use std::collections::VecDeque;

use crate::layout::KeyCode;

// `NativeCore` language IDs.
pub const LANG_ENGLISH: i32 = 0;
pub const LANG_CHINESE: i32 = 1;
pub const LANG_JAPANESE: i32 = 2;
pub const LANG_WUBI: i32 = 3;

/// What an edit that ends typing (`finishTyping`) asks of the engine first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum EndTyping {
    Nothing = 0,
    Flush = 1,
    Clear = 2,
    Undo = 3,
}

/// Drops English auto-shift from a queued key replayed in a non-English language (#351).
pub fn without_english_shift(text: &str, user_shift: Option<bool>) -> String {
    if user_shift != Some(true) && text.len() == 1 {
        let b = text.as_bytes()[0];
        if b.is_ascii_uppercase() {
            return ((b + 32) as char).to_string();
        }
    }
    text.to_owned()
}

/// Applies user Shift or field auto-capitalisation to an English letter (#479).
pub fn english_letter(text: &str, user_shift: Option<bool>, field_capital: bool) -> String {
    match user_shift {
        Some(true) => text.to_owned(),
        Some(false) => text.to_lowercase(),
        None => {
            if field_capital {
                text.to_uppercase()
            } else {
                text.to_lowercase()
            }
        }
    }
}

/// Resolves what `finishTyping` asks of the engine for `(lang, composing, undo)` (#379).
pub const fn end_typing(lang: i32, composing: bool, undo: bool) -> EndTyping {
    if undo && lang == LANG_JAPANESE {
        EndTyping::Undo
    } else if !composing {
        EndTyping::Nothing
    } else if lang == LANG_CHINESE || lang == LANG_WUBI {
        EndTyping::Clear
    } else {
        EndTyping::Flush
    }
}

/// Resolves the target language when tapping the globe key (#526).
pub fn globe_target(order: &[i32], lang: i32, quick: bool, last: i32) -> i32 {
    if order.is_empty() {
        return lang;
    }
    if !quick || !order.contains(&LANG_ENGLISH) {
        let idx = order.iter().position(|&x| x == lang).map_or(0, |i| i + 1);
        return order[idx % order.len()];
    }
    if lang != LANG_ENGLISH {
        return LANG_ENGLISH;
    }
    if last != LANG_ENGLISH && order.contains(&last) {
        return last;
    }
    order
        .iter()
        .copied()
        .find(|&x| x != LANG_ENGLISH)
        .unwrap_or(LANG_ENGLISH)
}

/// Updates the remembered non-English language after switching `from` -> `to` (#526).
pub const fn last_other(from: i32, to: i32, last: i32) -> i32 {
    if to != LANG_ENGLISH {
        to
    } else if from != LANG_ENGLISH {
        from
    } else {
        last
    }
}

/// Keeps `lang` if enabled in `order`, else English if enabled, else the first enabled language (#526).
pub fn on_language(lang: i32, order: &[i32]) -> i32 {
    if order.contains(&lang) {
        lang
    } else if order.contains(&LANG_ENGLISH) {
        LANG_ENGLISH
    } else {
        order.first().copied().unwrap_or(LANG_ENGLISH)
    }
}

/// A queued key tap with metadata captured at tap time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingKey {
    pub code: KeyCode,
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub user_shift: Option<bool>,
    pub time_ms: i64,
    pub alternate: bool,
}

#[derive(Debug, Clone)]
enum QueueEntry {
    Key(WaitingKey),
    Action(u64),
    Switch(u64),
}

/// Result of advancing [`WaitingQueue::pop_drain_step`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrainStep {
    /// Drain paused or finished; `fed_for_rime` is >0 when keys waited on Rime startup.
    Done { fed_for_rime: i32 },
    /// Feed this queued key (caller must call `end_feed_step()` in `finally`).
    FeedKey(WaitingKey),
    /// Run queued action `id` (caller must call `end_feed_step()` in `finally`).
    RunAction(u64),
    /// Start queued switch `id` with `generation`.
    StartSwitch { id: u64, generation: u64 },
}

/// Serial input queue state machine (`WaitingKeys.kt`, #351, #739).
#[derive(Debug, Default)]
pub struct WaitingQueue {
    queue: VecDeque<QueueEntry>,
    switching: bool,
    feeding: bool,
    generation: u64,
    for_rime: bool,
    fed_in_drain: i32,
}

impl WaitingQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a key code may be held in the waiting queue.
    pub const fn can_hold_code(code: KeyCode) -> bool {
        matches!(
            code,
            KeyCode::Text
                | KeyCode::T9
                | KeyCode::T9Sep
                | KeyCode::T9Clear
                | KeyCode::T9Mode
                | KeyCode::Space
                | KeyCode::Enter
                | KeyCode::Delete
                | KeyCode::Globe
                | KeyCode::Symbols
                | KeyCode::Symbols2
                | KeyCode::Digits
                | KeyCode::Letters
        )
    }

    /// Whether a key starts Chinese composition while the engine is still starting up.
    pub fn starts_composing(code: KeyCode, text: &str, alternate: bool) -> bool {
        if alternate {
            return false;
        }
        if code == KeyCode::T9 {
            return true;
        }
        if code == KeyCode::Text {
            let mut chars = text.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                return ch.is_alphabetic() && (ch as u32) < 0x80;
            }
        }
        false
    }

    /// Whether an action running now is in input order (either draining, or queue empty and not switching).
    pub fn idle(&self) -> bool {
        self.feeding || (self.queue.is_empty() && !self.switching)
    }

    pub fn has_keys(&self) -> bool {
        self.queue.iter().any(|e| matches!(e, QueueEntry::Key(_)))
    }

    pub fn has_composing(&self) -> bool {
        !self.reading().is_empty()
    }

    /// Decides whether `key` should wait in the queue; pushes it and returns `true` if held.
    pub fn hold(&mut self, key: WaitingKey, chinese_starting: bool) -> bool {
        if self.feeding || !Self::can_hold_code(key.code) {
            return false;
        }
        if self.queue.is_empty()
            && !self.switching
            && (!chinese_starting || !Self::starts_composing(key.code, &key.text, key.alternate))
        {
            return false;
        }
        self.queue.push_back(QueueEntry::Key(key));
        if chinese_starting {
            self.for_rime = true;
        }
        true
    }

    /// Returns `true` if the action should run immediately; `false` if queued behind pending work.
    pub fn enqueue_action(&mut self, id: u64) -> bool {
        if self.idle() {
            true
        } else {
            self.queue.push_back(QueueEntry::Action(id));
            false
        }
    }

    /// Returns `Some(generation)` if the switch starts immediately, `None` if queued.
    pub fn enqueue_switch(&mut self, id: u64) -> Option<u64> {
        if self.idle() {
            self.switching = true;
            Some(self.generation)
        } else {
            self.queue.push_back(QueueEntry::Switch(id));
            None
        }
    }

    /// Begins the completion edit of a switch started at `started_generation`.
    /// Returns `true` if the switch is still valid (caller must run edit, then `end_switch_edit` + drain).
    pub fn begin_switch_finish(&mut self, started_generation: u64) -> bool {
        if started_generation == self.generation {
            self.switching = false;
            self.feeding = true;
            true
        } else {
            false
        }
    }

    /// Clears `feeding` after a switch edit finishes (before draining).
    pub fn end_switch_edit(&mut self) {
        self.feeding = false;
    }

    /// Clears all queued entries and invalidates any in-flight switch.
    pub fn cancel(&mut self) {
        self.queue.clear();
        self.switching = false;
        self.generation = self.generation.wrapping_add(1);
        self.for_rime = false;
        self.fed_in_drain = 0;
    }

    /// Pops the next step to execute during a drain loop.
    pub fn pop_drain_step(&mut self, ready: bool) -> DrainStep {
        if self.switching {
            return self.finish_drain();
        }
        let Some(front) = self.queue.front() else {
            return self.finish_drain();
        };
        if matches!(front, QueueEntry::Key(_)) && !ready {
            return self.finish_drain();
        }
        let Some(entry) = self.queue.pop_front() else {
            return self.finish_drain();
        };
        match entry {
            QueueEntry::Switch(id) => {
                self.switching = true;
                DrainStep::StartSwitch {
                    id,
                    generation: self.generation,
                }
            }
            QueueEntry::Key(k) => {
                self.feeding = true;
                self.fed_in_drain += 1;
                DrainStep::FeedKey(k)
            }
            QueueEntry::Action(id) => {
                self.feeding = true;
                DrainStep::RunAction(id)
            }
        }
    }

    /// Clears `feeding` after a `FeedKey` or `RunAction` step finishes.
    pub fn end_feed_step(&mut self) {
        self.feeding = false;
    }

    fn finish_drain(&mut self) -> DrainStep {
        let fed = if self.fed_in_drain > 0 && self.for_rime {
            self.fed_in_drain
        } else {
            0
        };
        self.fed_in_drain = 0;
        if !self.has_keys() {
            self.for_rime = false;
        }
        DrainStep::Done { fed_for_rime: fed }
    }

    /// Reconstructs the Chinese composing reading represented by currently queued keys.
    pub fn reading(&self) -> String {
        let mut reading = String::new();
        for entry in &self.queue {
            let QueueEntry::Key(key) = entry else {
                reading.clear();
                continue;
            };
            if key.alternate {
                reading.clear();
                continue;
            }
            match key.code {
                KeyCode::Text | KeyCode::T9 => reading.push_str(&key.text),
                KeyCode::T9Sep => {
                    if !reading.is_empty() && !reading.ends_with('\'') {
                        reading.push('\'');
                    }
                }
                KeyCode::T9Clear => reading.clear(),
                KeyCode::Delete => {
                    reading.pop();
                }
                _ => reading.clear(),
            }
        }
        reading
    }
}

/// Encodes a [`DrainStep`] into a compact little-endian byte buffer for JNI.
///
/// Format:
/// - `0` (Done): `[0u8, fed_for_rime: i32]`
/// - `1` (FeedKey): `[1u8, code: u8, user_shift: i8 (-1/0/1), alternate: u8, x: i32, y: i32, time_ms: i64, text_len: u32, text_utf8...]`
/// - `2` (RunAction): `[2u8, id: u64]`
/// - `3` (StartSwitch): `[3u8, id: u64, generation: u64]`
pub fn encode_drain_step(step: &DrainStep) -> Vec<u8> {
    match step {
        DrainStep::Done { fed_for_rime } => {
            let mut out = Vec::with_capacity(5);
            out.push(0);
            out.extend_from_slice(&fed_for_rime.to_le_bytes());
            out
        }
        DrainStep::FeedKey(k) => {
            let mut out = Vec::with_capacity(24 + k.text.len());
            out.push(1);
            out.push(k.code as u8);
            out.push(match k.user_shift {
                None => (-1i8) as u8,
                Some(false) => 0,
                Some(true) => 1,
            });
            out.push(k.alternate as u8);
            out.extend_from_slice(&k.x.to_le_bytes());
            out.extend_from_slice(&k.y.to_le_bytes());
            out.extend_from_slice(&k.time_ms.to_le_bytes());
            out.extend_from_slice(&(k.text.len() as u32).to_le_bytes());
            out.extend_from_slice(k.text.as_bytes());
            out
        }
        DrainStep::RunAction(id) => {
            let mut out = Vec::with_capacity(9);
            out.push(2);
            out.extend_from_slice(&id.to_le_bytes());
            out
        }
        DrainStep::StartSwitch { id, generation } => {
            let mut out = Vec::with_capacity(17);
            out.push(3);
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&generation.to_le_bytes());
            out
        }
    }
}

/// Multi-tap literal character cycler for 9-key ABC fallback mode (`NineKeyMultiTap`, #739).
#[derive(Debug, Clone)]
pub struct NineKeyMultiTapState {
    timeout_ms: i64,
    last_digit: char,
    last_index: usize,
    last_at_ms: i64,
    last_upper: bool,
    last_include_digit: bool,
    last_target_id: u64,
}

impl NineKeyMultiTapState {
    pub const DEFAULT_TIMEOUT_MS: i64 = 750;

    pub fn new(timeout_ms: i64) -> Self {
        Self {
            timeout_ms,
            last_digit: '\0',
            last_index: 0,
            last_at_ms: 0,
            last_upper: false,
            last_include_digit: true,
            last_target_id: 0,
        }
    }

    pub const fn cycle_for(digit: char) -> &'static str {
        match digit {
            '2' => "abc2",
            '3' => "def3",
            '4' => "ghi4",
            '5' => "jkl5",
            '6' => "mno6",
            '7' => "pqrs7",
            '8' => "tuv8",
            '9' => "wxyz9",
            _ => "",
        }
    }

    /// Processes a tap on `digit`. Returns `Some((text, replace_previous))` or `None` if unsupported.
    pub fn tap(
        &mut self,
        digit: char,
        upper: bool,
        now_ms: i64,
        include_digit: bool,
        target_id: u64,
    ) -> Option<(String, bool)> {
        let same = digit == self.last_digit
            && target_id == self.last_target_id
            && now_ms.saturating_sub(self.last_at_ms) <= self.timeout_ms;
        let use_digit = if same {
            self.last_include_digit
        } else {
            include_digit
        };
        let full = Self::cycle_for(digit);
        let chars: Vec<char> = if use_digit {
            full.chars().collect()
        } else {
            full.chars().filter(|c| c.is_alphabetic()).collect()
        };
        if chars.is_empty() {
            return None;
        }
        let index = if same {
            (self.last_index + 1) % chars.len()
        } else {
            0
        };
        let use_upper = if same { self.last_upper } else { upper };
        self.last_digit = digit;
        self.last_index = index;
        self.last_at_ms = now_ms;
        self.last_upper = use_upper;
        self.last_include_digit = use_digit;
        self.last_target_id = target_id;
        let ch = chars[index];
        let out = if use_upper && ch.is_alphabetic() {
            ch.to_uppercase().to_string()
        } else {
            ch.to_string()
        };
        Some((out, same))
    }

    pub fn reset(&mut self) {
        self.last_digit = '\0';
        self.last_index = 0;
        self.last_at_ms = 0;
        self.last_upper = false;
        self.last_include_digit = true;
        self.last_target_id = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_key(code: KeyCode, text: &str, alternate: bool) -> WaitingKey {
        WaitingKey {
            code,
            text: text.to_owned(),
            x: 1,
            y: 2,
            user_shift: None,
            time_ms: 0,
            alternate,
        }
    }

    #[test]
    fn shift_and_end_typing_and_globe_rules() {
        assert_eq!(without_english_shift("R", None), "r");
        assert_eq!(without_english_shift("R", Some(false)), "r");
        assert_eq!(without_english_shift("R", Some(true)), "R");
        assert_eq!(without_english_shift("AB", None), "AB");

        assert_eq!(english_letter("h", Some(false), true), "h");
        assert_eq!(english_letter("h", None, true), "H");
        assert_eq!(english_letter("H", None, false), "h");
        assert_eq!(english_letter("H", Some(true), false), "H");

        assert_eq!(end_typing(LANG_JAPANESE, false, true), EndTyping::Undo);
        assert_eq!(end_typing(LANG_JAPANESE, true, true), EndTyping::Undo);
        assert_eq!(end_typing(LANG_JAPANESE, true, false), EndTyping::Flush);
        assert_eq!(end_typing(LANG_ENGLISH, true, true), EndTyping::Flush);
        assert_eq!(end_typing(LANG_CHINESE, true, true), EndTyping::Clear);
        assert_eq!(end_typing(LANG_WUBI, true, false), EndTyping::Clear);
        assert_eq!(end_typing(LANG_WUBI, false, true), EndTyping::Nothing);

        let all = [LANG_ENGLISH, LANG_CHINESE, LANG_JAPANESE];
        assert_eq!(
            globe_target(&all, LANG_ENGLISH, true, LANG_ENGLISH),
            LANG_CHINESE
        );
        assert_eq!(
            globe_target(&all, LANG_CHINESE, true, LANG_CHINESE),
            LANG_ENGLISH
        );
        assert_eq!(
            globe_target(&all, LANG_ENGLISH, true, LANG_JAPANESE),
            LANG_JAPANESE
        );
        assert_eq!(
            globe_target(&all, LANG_CHINESE, false, LANG_CHINESE),
            LANG_JAPANESE
        );
        assert_eq!(
            globe_target(
                &[LANG_JAPANESE, LANG_CHINESE],
                LANG_JAPANESE,
                true,
                LANG_JAPANESE
            ),
            LANG_CHINESE
        );

        assert_eq!(
            last_other(LANG_JAPANESE, LANG_ENGLISH, LANG_ENGLISH),
            LANG_JAPANESE
        );
        assert_eq!(
            last_other(LANG_ENGLISH, LANG_CHINESE, LANG_JAPANESE),
            LANG_CHINESE
        );
        assert_eq!(
            last_other(LANG_ENGLISH, LANG_ENGLISH, LANG_JAPANESE),
            LANG_JAPANESE
        );

        assert_eq!(
            on_language(LANG_WUBI, &[LANG_ENGLISH, LANG_CHINESE, LANG_JAPANESE]),
            LANG_ENGLISH
        );
        assert_eq!(
            on_language(LANG_ENGLISH, &[LANG_CHINESE, LANG_JAPANESE]),
            LANG_CHINESE
        );
    }

    #[test]
    fn waiting_queue_tracks_nine_key_reading_and_drain() {
        let mut q = WaitingQueue::new();
        assert!(!q.hold(mk_key(KeyCode::Space, " ", false), true));
        assert!(q.hold(mk_key(KeyCode::T9, "9", false), true));
        assert!(q.hold(mk_key(KeyCode::T9, "4", false), true));
        assert!(q.hold(mk_key(KeyCode::T9Sep, "@", false), true));
        assert!(q.hold(mk_key(KeyCode::T9, "2", false), true));
        assert!(q.hold(mk_key(KeyCode::T9, "6", false), true));
        assert_eq!(q.reading(), "94'26");
        assert!(q.hold(mk_key(KeyCode::Delete, "", false), true));
        assert_eq!(q.reading(), "94'2");
        assert!(q.hold(mk_key(KeyCode::T9Clear, ",", false), true));
        assert_eq!(q.reading(), "");
        assert!(!q.has_composing());
        assert!(q.has_keys());

        // Not ready yet -> Done with 0 fed.
        assert_eq!(q.pop_drain_step(false), DrainStep::Done { fed_for_rime: 0 });
        assert!(q.has_keys());

        // Ready -> feeds all 7 keys then reports fed_for_rime = 7.
        let mut count = 0;
        loop {
            match q.pop_drain_step(true) {
                DrainStep::FeedKey(_) => {
                    count += 1;
                    q.end_feed_step();
                }
                DrainStep::Done { fed_for_rime } => {
                    assert_eq!(fed_for_rime, 7);
                    break;
                }
                other => panic!("unexpected step {other:?}"),
            }
        }
        assert_eq!(count, 7);
        assert!(q.idle());
    }

    #[test]
    fn waiting_queue_cancel_invalidates_inflight_switch() {
        let mut q = WaitingQueue::new();
        let gen = q.enqueue_switch(1).expect("starts immediately");
        assert!(q.hold(mk_key(KeyCode::Text, "a", false), false));
        assert!(q.enqueue_switch(2).is_none());
        q.cancel();
        assert!(!q.begin_switch_finish(gen));
        assert!(q.idle());
        assert!(!q.has_keys());
    }

    #[test]
    fn nine_key_multitap_cycles_and_resets() {
        let mut mt = NineKeyMultiTapState::new(750);
        assert_eq!(mt.tap('2', true, 1000, true, 1), Some(("A".into(), false)));
        assert_eq!(mt.tap('2', false, 1200, true, 1), Some(("B".into(), true)));
        assert_eq!(mt.tap('2', false, 1400, true, 1), Some(("C".into(), true)));
        assert_eq!(mt.tap('2', false, 1600, true, 1), Some(("2".into(), true)));
        assert_eq!(mt.tap('2', false, 1800, true, 1), Some(("A".into(), true)));
        // Target change resets cycle.
        assert_eq!(mt.tap('2', false, 1900, true, 2), Some(("a".into(), false)));
        // Timeout resets cycle.
        assert_eq!(mt.tap('2', false, 2700, true, 2), Some(("a".into(), false)));
        // Letter-only mode omits digit.
        mt.reset();
        assert_eq!(
            mt.tap('2', false, 3000, false, 1),
            Some(("a".into(), false))
        );
        assert_eq!(mt.tap('2', false, 3100, false, 1), Some(("b".into(), true)));
        assert_eq!(mt.tap('2', false, 3200, false, 1), Some(("c".into(), true)));
        assert_eq!(mt.tap('2', false, 3300, false, 1), Some(("a".into(), true)));
    }
}
