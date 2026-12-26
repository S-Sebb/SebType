//! Engine-thread shadow text buffer (`EngineText`) and key sequence tracker (`Keys`)
//! extracted from `Keys.kt` (#280, #241, #453).

/// Tracks generation counters and in-flight key IDs so stale engine results are dropped
/// after external field changes and pending keys are replayed in order.
#[derive(Debug, Default)]
pub struct KeySequenceTracker {
    reads: i32,
    next_id: u64,
    typed: Vec<u64>,
}

impl KeySequenceTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current read generation for an engine request.
    pub fn ask(&self) -> i32 {
        self.reads
    }

    /// Whether a request issued at `asked_reads` is still current.
    pub fn fresh(&self, asked_reads: i32) -> bool {
        asked_reads == self.reads
    }

    /// Registers a newly typed key and returns its unique ID.
    pub fn push(&mut self) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.typed.push(id);
        id
    }

    /// Marks a previously pushed key ID as completed (removes first matching occurrence).
    pub fn done(&mut self, id: u64) {
        if let Some(pos) = self.typed.iter().position(|&k| k == id) {
            self.typed.remove(pos);
        }
    }

    /// Bumps the read generation and drains pending key IDs in FIFO order for replay.
    pub fn reread(&mut self) -> Vec<u64> {
        self.reads = self.reads.wrapping_add(1);
        std::mem::take(&mut self.typed)
    }

    /// Bumps the read generation and drops all pending keys (field switched).
    pub fn forget(&mut self) {
        self.reads = self.reads.wrapping_add(1);
        self.typed.clear();
    }
}

/// Shadow of text before the cursor as the engine's results so far leave it (`EngineText`).
///
/// Tracks `before` in UTF-16 code units internally to match Kotlin `StringBuilder.setLength`
/// semantics identically even when astral emoji/surrogate pairs are deleted.
#[derive(Debug, Default, Clone)]
pub struct EngineTextModel {
    before_u16: Vec<u16>,
    preedit: String,
}

impl EngineTextModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the text before the active composing text as read from the field.
    pub fn read(&mut self, text: &str) {
        self.before_u16.clear();
        self.before_u16.extend(text.encode_utf16());
    }

    /// Enters a new field with `text` before the cursor and an empty preedit.
    pub fn enter(&mut self, text: &str) {
        self.read(text);
        self.preedit.clear();
    }

    /// Applies an engine result: optional reopen drop, delete drop, commit append, and new preedit.
    pub fn record(
        &mut self,
        recompose: bool,
        compose_before: i32,
        delete_before: i32,
        commit: &str,
        preedit: &str,
    ) {
        if recompose {
            self.drop_units(compose_before);
        }
        self.drop_units(delete_before);
        self.before_u16.extend(commit.encode_utf16());
        self.preedit.clear();
        self.preedit.push_str(preedit);
    }

    /// Applies a key the engine did not take: literal text appended, or `None` for one-unit delete.
    pub fn typed(&mut self, text: Option<&str>) {
        match text {
            Some(s) => self.before_u16.extend(s.encode_utf16()),
            None => self.drop_units(1),
        }
    }

    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    pub fn composing(&self) -> bool {
        !self.preedit.is_empty()
    }

    /// Full text a letter typed now follows (`before + preedit`).
    pub fn full_text(&self) -> String {
        let mut out = String::with_capacity(self.before_u16.len() + self.preedit.len());
        for r in char::decode_utf16(self.before_u16.iter().copied()) {
            out.push(r.unwrap_or('\u{FFFD}'));
        }
        out.push_str(&self.preedit);
        out
    }

    /// Zero-allocation auto-capitalisation check scanning backwards over `(before_u16, preedit)`.
    pub fn should_capitalise(&self, caps_flags: i32) -> bool {
        crate::text_rules::should_capitalise_u16_and_tail(
            &self.before_u16,
            &self.preedit,
            caps_flags,
            true,
        )
    }

    fn drop_units(&mut self, n: i32) {
        if n <= 0 {
            return;
        }
        let keep = self.before_u16.len().saturating_sub(n as usize);
        self.before_u16.truncate(keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_text_matches_kotlin_semantics() {
        let mut t = EngineTextModel::new();
        t.enter("");
        for p in ["H", "He", "Hel"] {
            t.record(false, 0, 0, "", p);
        }
        assert!(t.composing());
        assert_eq!(t.preedit(), "Hel");
        t.record(false, 0, 0, "Hello ", "");
        assert!(!t.composing());
        assert_eq!(t.full_text(), "Hello ");

        // Reopened word drops compose_before units before setting preedit.
        t.enter("Hi there ");
        t.record(true, 6, 0, "", "there");
        assert_eq!(t.full_text(), "Hi there");

        // Untaken keys: literal append and single-unit delete.
        t.enter("Hi");
        t.typed(Some("."));
        t.typed(None);
        t.typed(None);
        assert_eq!(t.full_text(), "H");
    }

    #[test]
    fn key_sequence_tracker_handles_reread_and_forget() {
        let mut ks = KeySequenceTracker::new();
        let a1 = ks.ask();
        assert!(ks.fresh(a1));
        let k1 = ks.push();
        let k2 = ks.push();
        ks.done(k1);
        let replay = ks.reread();
        assert_eq!(replay, vec![k2]);
        assert!(!ks.fresh(a1));
        let a2 = ks.ask();
        assert!(ks.fresh(a2));
        let _k3 = ks.push();
        ks.forget();
        assert!(!ks.fresh(a2));
        assert!(ks.reread().is_empty());
    }
}
