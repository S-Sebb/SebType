// SebType core: unified RAM-only per-app rolling turn context and recency-weighted session cache (#815).
// Strictly in-memory, never persisted, synced, or logged. Thread-safe for concurrent LM worker reads.
// Apache-2.0, SebType.

use std::collections::{HashMap, VecDeque};
use std::ops::{Add, AddAssign};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::types::Lang;

/// Monotonic timestamp relative to a clock origin. Supports deterministic synthetic clocks in tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimePoint(pub Duration);

impl TimePoint {
    pub const ZERO: Self = Self(Duration::ZERO);

    pub const fn from_secs(secs: u64) -> Self {
        Self(Duration::from_secs(secs))
    }

    pub const fn from_millis(millis: u64) -> Self {
        Self(Duration::from_millis(millis))
    }

    pub fn saturating_duration_since(self, earlier: Self) -> Duration {
        self.0.saturating_sub(earlier.0)
    }

    pub fn checked_duration_since(self, earlier: Self) -> Option<Duration> {
        self.0.checked_sub(earlier.0)
    }
}

impl Add<Duration> for TimePoint {
    type Output = Self;
    fn add(self, rhs: Duration) -> Self::Output {
        Self(self.0 + rhs)
    }
}

impl AddAssign<Duration> for TimePoint {
    fn add_assign(&mut self, rhs: Duration) {
        self.0 += rhs;
    }
}

pub type Clock = Arc<dyn Fn() -> TimePoint + Send + Sync>;

pub fn default_clock() -> Clock {
    let origin = Instant::now();
    Arc::new(move || TimePoint(origin.elapsed()))
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionMatch {
    pub text: String,
    pub reading: String,
    pub lang: Lang,
    pub count: u32,
    pub weight: f32,
}

struct Turn {
    text: String,
    timestamp: TimePoint,
}

struct SessionEntry {
    text: String,
    reading: String,
    lang: Lang,
    count: u32,
    last_time: TimePoint,
}

#[derive(Default)]
struct ScopeData {
    turns: VecDeque<Turn>,
    turn_bytes: usize,
    entries: Vec<SessionEntry>,
    lru_tick: u64,
}

#[derive(Default)]
struct State {
    scopes: HashMap<String, ScopeData>,
    lru_clock: u64,
}

pub struct RecentContext {
    clock: Clock,
    state: Mutex<State>,
}

impl Default for RecentContext {
    fn default() -> Self {
        Self::new(default_clock())
    }
}

fn trim_turn(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

fn compact_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b == b' ' || b == b'\'' || b == b'\t' {
            continue;
        }
        out.push(b.to_ascii_lowercase() as char);
    }
    out
}

/// Extracts syllable initials from space-separated tokens (e.g. `"mao gou ji ya"` -> `"mgjy"`).
fn token_initials(s: &str) -> String {
    let mut out = String::new();
    let mut in_token = false;
    for b in s.bytes() {
        if b == b' ' || b == b'\'' || b == b'\t' {
            in_token = false;
        } else if !in_token {
            in_token = true;
            out.push(b.to_ascii_lowercase() as char);
        }
    }
    out
}

fn entry_matches_query(
    text: &str,
    reading: &str,
    query: &str,
    query_lower: &str,
    query_compact: &str,
) -> bool {
    if !reading.is_empty() {
        if reading.starts_with(query) {
            return true;
        }
        let read_lower = reading.to_ascii_lowercase();
        if read_lower.starts_with(query_lower) {
            return true;
        }
        let read_compact = compact_lower(reading);
        if !query_compact.is_empty() && read_compact.starts_with(query_compact) {
            return true;
        }
        if reading.contains(' ') || reading.contains('\'') {
            let initials = token_initials(reading);
            if !query_compact.is_empty()
                && !initials.is_empty()
                && initials.starts_with(query_compact)
            {
                return true;
            }
        }
    }
    if !text.is_empty() {
        if text.starts_with(query) {
            return true;
        }
        let text_lower = text.to_ascii_lowercase();
        if text_lower.starts_with(query_lower) {
            return true;
        }
    }
    false
}

fn is_cjk_or_kana(ch: char) -> bool {
    let cp = ch as u32;
    (0x3040..=0x30ff).contains(&cp)
        || (0x3400..=0x4dbf).contains(&cp)
        || (0x4e00..=0x9fff).contains(&cp)
        || (0xf900..=0xfaff).contains(&cp)
        || (0x20000..=0x3134f).contains(&cp)
}

fn is_spaced_word_char(ch: char) -> bool {
    ch.is_alphanumeric() && !is_cjk_or_kana(ch)
}

impl RecentContext {
    pub const MAX_SCOPES: usize = 8;
    pub const MAX_TURNS_PER_SCOPE: usize = 16;
    pub const MAX_TURN_BYTES_PER_SCOPE: usize = 1024;
    pub const TURN_TTL: Duration = Duration::from_secs(300);

    pub const MAX_SESSION_ENTRIES_PER_SCOPE: usize = 128;
    pub const SESSION_TTL: Duration = Duration::from_secs(600);
    pub const SESSION_HALF_LIFE_SEC: f64 = 180.0;

    pub fn new(clock: Clock) -> Self {
        Self {
            clock,
            state: Mutex::new(State::default()),
        }
    }

    fn is_expired(timestamp: TimePoint, now: TimePoint, ttl: Duration) -> bool {
        now.checked_duration_since(timestamp)
            .is_some_and(|age| age >= ttl)
    }

    fn compute_decay(timestamp: TimePoint, now: TimePoint) -> f32 {
        if Self::is_expired(timestamp, now, Self::SESSION_TTL) {
            return 0.0;
        }
        if now <= timestamp {
            return 1.0;
        }
        let age_sec = now.saturating_duration_since(timestamp).as_secs_f64();
        let w = (-age_sec / Self::SESSION_HALF_LIFE_SEC).exp2();
        w.clamp(0.0, 1.0) as f32
    }

    /// Returns a UTF-8 safe tail of `s` bounded to at most `max_bytes` bytes.
    pub fn utf8_tail(s: &str, max_bytes: usize) -> String {
        if s.len() <= max_bytes {
            return s.to_owned();
        }
        let bytes = s.as_bytes();
        let mut cut = bytes.len() - max_bytes;
        while cut < bytes.len() && (bytes[cut] & 0xc0) == 0x80 {
            cut += 1;
        }
        s[cut..].to_owned()
    }

    /// Removes the last UTF-8 scalar value from `s` if non-empty.
    pub fn pop_last_utf8_char(s: &mut String) {
        let _ = s.pop();
    }

    /// Returns the byte length of the longest non-trivial UTF-8-boundary suffix of `recent` that
    /// matches a prefix of `live`, or `0` if none qualifies.
    fn suffix_prefix_overlap(recent: &str, live: &str) -> usize {
        if recent.is_empty() || live.is_empty() {
            return 0;
        }
        let max_len = recent.len().min(live.len());
        let min_start = recent.len() - max_len;
        let recent_bytes = recent.as_bytes();
        for (start, _) in recent.char_indices() {
            if start < min_start {
                continue;
            }
            let suffix = &recent[start..];
            if !live.starts_with(suffix) {
                continue;
            }
            if !suffix.chars().any(char::is_alphanumeric) {
                continue;
            }
            let at_turn_boundary = start == 0 || recent_bytes[start - 1] == b'\n';
            let tail = &live[suffix.len()..];
            let first_ch = suffix.chars().next();
            let last_ch = suffix.chars().next_back();
            let prev_ch = recent[..start].chars().next_back();
            let next_ch = tail.chars().next();

            let splits_spaced_left = !at_turn_boundary
                && prev_ch.is_some_and(is_spaced_word_char)
                && first_ch.is_some_and(is_spaced_word_char);
            let splits_spaced_right = last_ch.is_some_and(is_spaced_word_char)
                && next_ch.is_some_and(is_spaced_word_char);
            if splits_spaced_left || splits_spaced_right {
                continue;
            }

            let char_count = suffix.chars().count();
            let whole_live = tail.is_empty();
            if at_turn_boundary {
                if char_count >= 2 || whole_live {
                    return suffix.len();
                }
            } else if char_count >= 3 || (char_count >= 2 && (suffix.len() >= 4 || whole_live)) {
                return suffix.len();
            }
        }
        0
    }

    /// Composes cross-turn `recent` text with `live` on-screen context (deduplicating overlap and
    /// keeping a UTF-8 safe tail bounded by `max_bytes`). Never call for empty-field `next_words()`
    /// or `sentence_start()`.
    pub fn compose_context(recent: &str, live: &str, max_bytes: usize) -> String {
        if max_bytes == 0 {
            return String::new();
        }
        if recent.is_empty() || live.len() >= max_bytes {
            return Self::utf8_tail(live, max_bytes);
        }
        if live.is_empty() {
            let mut out = String::with_capacity(recent.len() + 1);
            out.push_str(recent);
            out.push('\n');
            return Self::utf8_tail(&out, max_bytes);
        }
        if live.contains(recent) {
            return Self::utf8_tail(live, max_bytes);
        }
        let overlap = Self::suffix_prefix_overlap(recent, live);
        if overlap > 0 {
            let prefix = &recent[..recent.len() - overlap];
            let mut combined = String::with_capacity(prefix.len() + live.len());
            combined.push_str(prefix);
            combined.push_str(live);
            return Self::utf8_tail(&combined, max_bytes);
        }
        let mut combined = String::with_capacity(recent.len() + 1 + live.len());
        combined.push_str(recent);
        combined.push('\n');
        combined.push_str(live);
        Self::utf8_tail(&combined, max_bytes)
    }

    fn touch_scope_locked<'a>(state: &'a mut State, scope: &str) -> &'a mut ScopeData {
        if state.scopes.contains_key(scope) {
            state.lru_clock += 1;
            let tick = state.lru_clock;
            let data = state.scopes.get_mut(scope).unwrap();
            data.lru_tick = tick;
            return data;
        }
        if state.scopes.len() >= Self::MAX_SCOPES {
            if let Some(victim) = state
                .scopes
                .iter()
                .min_by_key(|(_, d)| d.lru_tick)
                .map(|(k, _)| k.clone())
            {
                state.scopes.remove(&victim);
            }
        }
        state.lru_clock += 1;
        let tick = state.lru_clock;
        let data = state.scopes.entry(scope.to_owned()).or_default();
        data.lru_tick = tick;
        data
    }

    /// Records a finished committed utterance/line under `scope` at explicit time `now`.
    pub fn record_turn_at(&self, scope: &str, text: &str, now: TimePoint) {
        if scope.is_empty() {
            return;
        }
        let trimmed = trim_turn(text);
        if trimmed.is_empty() {
            return;
        }
        let stored = Self::utf8_tail(trimmed, Self::MAX_TURN_BYTES_PER_SCOPE);
        if stored.is_empty() {
            return;
        }

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let data = Self::touch_scope_locked(&mut state, scope);
        while let Some(front) = data.turns.front() {
            if !Self::is_expired(front.timestamp, now, Self::TURN_TTL) {
                break;
            }
            data.turn_bytes = data.turn_bytes.saturating_sub(front.text.len());
            data.turns.pop_front();
        }
        data.turn_bytes += stored.len();
        data.turns.push_back(Turn {
            text: stored,
            timestamp: now,
        });
        while data.turns.len() > 1
            && (data.turns.len() > Self::MAX_TURNS_PER_SCOPE
                || data.turn_bytes > Self::MAX_TURN_BYTES_PER_SCOPE)
        {
            if let Some(front) = data.turns.pop_front() {
                data.turn_bytes = data.turn_bytes.saturating_sub(front.text.len());
            }
        }
    }

    pub fn record_turn(&self, scope: &str, text: &str) {
        self.record_turn_at(scope, text, (self.clock)());
    }

    /// Returns non-expired turns in `scope` joined with `"\n"`, bounded to at most `max_bytes` UTF-8 bytes.
    pub fn recent_text_at(&self, scope: &str, now: TimePoint, max_bytes: usize) -> String {
        if scope.is_empty() || max_bytes == 0 {
            return String::new();
        }
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(data) = state.scopes.get(scope) else {
            return String::new();
        };
        if data.turns.is_empty() {
            return String::new();
        }

        let mut kept: Vec<&str> = Vec::new();
        let mut bytes = 0usize;
        for t in data.turns.iter().rev() {
            if Self::is_expired(t.timestamp, now, Self::TURN_TTL) {
                break;
            }
            let sep = usize::from(!kept.is_empty());
            if bytes + sep + t.text.len() > max_bytes {
                if kept.is_empty() {
                    return Self::utf8_tail(&t.text, max_bytes);
                }
                break;
            }
            kept.push(&t.text);
            bytes += sep + t.text.len();
        }
        if kept.is_empty() {
            return String::new();
        }
        let mut out = String::with_capacity(bytes);
        for s in kept.into_iter().rev() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(s);
        }
        out
    }

    pub fn recent_text(&self, scope: &str, max_bytes: usize) -> String {
        self.recent_text_at(scope, (self.clock)(), max_bytes)
    }

    /// Records a committed word/phrase/entity in `scope`'s session cache tagged with `lang`.
    pub fn record_commit_at(
        &self,
        scope: &str,
        text: &str,
        reading: &str,
        now: TimePoint,
        lang: Lang,
    ) {
        if scope.is_empty() {
            return;
        }
        let trimmed = trim_turn(text);
        if trimmed.is_empty() {
            return;
        }

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let data = Self::touch_scope_locked(&mut state, scope);
        data.entries
            .retain(|e| !Self::is_expired(e.last_time, now, Self::SESSION_TTL));

        for e in &mut data.entries {
            if e.text == trimmed && e.lang == lang {
                if !reading.is_empty() {
                    e.reading = reading.to_owned();
                }
                e.count = e.count.saturating_add(1);
                e.last_time = now;
                return;
            }
        }
        if data.entries.len() >= Self::MAX_SESSION_ENTRIES_PER_SCOPE {
            if let Some((oldest_idx, _)) = data
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.last_time)
            {
                data.entries.remove(oldest_idx);
            }
        }
        data.entries.push(SessionEntry {
            text: trimmed.to_owned(),
            reading: reading.to_owned(),
            lang,
            count: 1,
            last_time: now,
        });
    }

    pub fn record_commit(&self, scope: &str, text: &str, reading: &str, lang: Lang) {
        self.record_commit_at(scope, text, reading, (self.clock)(), lang);
    }

    /// Exponentially decayed recency weight in `[0, 1]` for `text` in `scope`.
    pub fn recency_weight_at(
        &self,
        scope: &str,
        text: &str,
        now: TimePoint,
        lang_filter: Option<Lang>,
    ) -> f32 {
        if scope.is_empty() || text.is_empty() {
            return 0.0;
        }
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(data) = state.scopes.get(scope) else {
            return 0.0;
        };
        let mut best = 0.0f32;
        for e in &data.entries {
            if e.text != text {
                continue;
            }
            if let Some(lf) = lang_filter {
                if e.lang != lf {
                    continue;
                }
            }
            best = best.max(Self::compute_decay(e.last_time, now));
        }
        best
    }

    pub fn recency_weight(&self, scope: &str, text: &str, lang_filter: Option<Lang>) -> f32 {
        self.recency_weight_at(scope, text, (self.clock)(), lang_filter)
    }

    /// Returns non-expired session entries in `scope` matching `prefix_or_reading`, ordered by weight descending.
    pub fn matching_entries_at(
        &self,
        scope: &str,
        prefix_or_reading: &str,
        now: TimePoint,
        max_results: usize,
        lang_filter: Option<Lang>,
    ) -> Vec<SessionMatch> {
        let mut out = Vec::new();
        if scope.is_empty() || prefix_or_reading.is_empty() || max_results == 0 {
            return out;
        }
        let query_lower = prefix_or_reading.to_ascii_lowercase();
        let query_compact = compact_lower(prefix_or_reading);

        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(data) = state.scopes.get(scope) else {
            return out;
        };
        for e in &data.entries {
            if let Some(lf) = lang_filter {
                if e.lang != lf {
                    continue;
                }
            }
            let w = Self::compute_decay(e.last_time, now);
            if w <= 0.0 {
                continue;
            }
            if entry_matches_query(
                &e.text,
                &e.reading,
                prefix_or_reading,
                &query_lower,
                &query_compact,
            ) {
                out.push(SessionMatch {
                    text: e.text.clone(),
                    reading: e.reading.clone(),
                    lang: e.lang,
                    count: e.count,
                    weight: w,
                });
            }
        }
        out.sort_by(|a, b| {
            b.weight
                .total_cmp(&a.weight)
                .then_with(|| b.count.cmp(&a.count))
        });
        out.truncate(max_results);
        out
    }

    pub fn matching_entries(
        &self,
        scope: &str,
        prefix_or_reading: &str,
        max_results: usize,
        lang_filter: Option<Lang>,
    ) -> Vec<SessionMatch> {
        self.matching_entries_at(
            scope,
            prefix_or_reading,
            (self.clock)(),
            max_results,
            lang_filter,
        )
    }

    /// Snapshots all non-expired session entries in `scope` as a lowercased-ASCII text -> max decayed weight map.
    pub fn session_weights_at(
        &self,
        scope: &str,
        now: TimePoint,
        lang_filter: Option<Lang>,
    ) -> HashMap<String, f32> {
        let mut out = HashMap::new();
        if scope.is_empty() {
            return out;
        }
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(data) = state.scopes.get(scope) else {
            return out;
        };
        if data.entries.is_empty() {
            return out;
        }
        out.reserve(data.entries.len());
        for e in &data.entries {
            if let Some(lf) = lang_filter {
                if e.lang != lf {
                    continue;
                }
            }
            let w = Self::compute_decay(e.last_time, now);
            if w <= 0.0 {
                continue;
            }
            let key = e.text.to_ascii_lowercase();
            let cur = out.entry(key).or_insert(0.0f32);
            if w > *cur {
                *cur = w;
            }
        }
        out
    }

    pub fn session_weights(&self, scope: &str, lang_filter: Option<Lang>) -> HashMap<String, f32> {
        self.session_weights_at(scope, (self.clock)(), lang_filter)
    }

    pub fn clear_scope(&self, scope: &str) {
        if scope.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.scopes.remove(scope);
    }

    pub fn clear_all(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.scopes.clear();
    }

    pub fn is_empty(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.scopes.is_empty()
    }

    pub fn scope_count(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.scopes.len()
    }
}
