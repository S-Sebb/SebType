//! Full-width Chinese punctuation mapping and post-digit ASCII separator state machine.

/// Tracks whether a digit or a post-digit half-width separator was just committed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DigitSepState {
    #[default]
    Idle,
    AfterDigit,
    AfterSep(u8),
}

/// Stateful Chinese full-width punctuation converter for [`super::PinyinEngine`].
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PunctuationState {
    double_quote_open: bool,
    single_quote_open: bool,
    digit_sep: DigitSepState,
}

/// Outcome of mapping an ASCII punctuation byte.
pub(super) struct PunctOutput {
    pub text: &'static str,
    pub append_context: bool,
}

impl PunctuationState {
    pub(super) fn reset_digit_separator(&mut self) {
        self.digit_sep = DigitSepState::Idle;
    }

    pub(super) fn mark_digit_committed(&mut self) {
        self.digit_sep = DigitSepState::AfterDigit;
    }

    pub(super) fn reset_quotes(&mut self) {
        self.double_quote_open = false;
        self.single_quote_open = false;
    }

    /// Reconciles quote parity from incoming surrounding `before` text.
    /// When `before` explicitly contains `“`/`”` (or `‘`/`’`), updates that quote's state
    /// unconditionally from the last quote character; otherwise preserves it when `continuous`
    /// is true and resets it to `false` on a context jump.
    pub(super) fn reconcile_quotes_from_context(&mut self, before: &str, continuous: bool) {
        if let Some(last_dq) = before.chars().rev().find(|&c| c == '“' || c == '”') {
            self.double_quote_open = last_dq == '“';
        } else if !continuous {
            self.double_quote_open = false;
        }
        if let Some(last_sq) = before.chars().rev().find(|&c| c == '‘' || c == '’') {
            self.single_quote_open = last_sq == '‘';
        } else if !continuous {
            self.single_quote_open = false;
        }
    }

    /// Reconciles quote parity after popping a single character via idle `BackSpace`.
    /// When the popped character is a closing quote (`”`/`’`) and no earlier quote remains in
    /// the retained context window (e.g. its matching opening quote was trimmed), re-arms the
    /// open state so the next quote key emits the closing quote again.
    pub(super) fn reconcile_after_pop(&mut self, popped: char, remaining_before: &str) {
        match popped {
            '“' | '”' => {
                self.double_quote_open = remaining_before
                    .chars()
                    .rev()
                    .find(|&c| c == '“' || c == '”')
                    .map_or(popped == '”', |c| c == '“');
            }
            '‘' | '’' => {
                self.single_quote_open = remaining_before
                    .chars()
                    .rev()
                    .find(|&c| c == '‘' || c == '’')
                    .map_or(popped == '’', |c| c == '‘');
            }
            _ => {}
        }
    }

    pub(super) fn map(&mut self, ch: u8, full_width: bool) -> Option<PunctOutput> {
        if !full_width {
            self.digit_sep = DigitSepState::Idle;
            return None;
        }
        if matches!(ch, b',' | b'.' | b':') {
            match self.digit_sep {
                DigitSepState::AfterDigit => {
                    self.digit_sep = DigitSepState::AfterSep(ch);
                    return Some(PunctOutput {
                        text: match ch {
                            b',' => ",",
                            b'.' => ".",
                            _ => ":",
                        },
                        append_context: false,
                    });
                }
                DigitSepState::AfterSep(prev) if prev == ch => {
                    self.digit_sep = DigitSepState::Idle;
                    return Some(PunctOutput {
                        text: match ch {
                            b',' => "，",
                            b'.' => "。",
                            _ => "：",
                        },
                        append_context: false,
                    });
                }
                _ => {}
            }
        }
        self.digit_sep = DigitSepState::Idle;

        let text = match ch {
            b',' => "，",
            b'.' => "。",
            b';' => "；",
            b':' => "：",
            b'?' => "？",
            b'!' => "！",
            b'(' => "（",
            b')' => "）",
            b'<' => "《",
            b'>' => "》",
            b'[' => "【",
            b']' => "】",
            b'\\' => "、",
            b'^' => "……",
            b'_' => "——",
            b'$' => "￥",
            b'~' => "～",
            b'"' => {
                let q = if self.double_quote_open { "”" } else { "“" };
                self.double_quote_open = !self.double_quote_open;
                q
            }
            b'\'' => {
                let q = if self.single_quote_open { "’" } else { "‘" };
                self.single_quote_open = !self.single_quote_open;
                q
            }
            _ => return None,
        };
        Some(PunctOutput {
            text,
            append_context: true,
        })
    }
}
