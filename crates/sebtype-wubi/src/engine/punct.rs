//! Full-width Chinese punctuation mapping and post-digit ASCII separator state machine.

/// Tracks whether the user just committed an ASCII digit or a half-width separator after a digit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DigitSepState {
    #[default]
    Idle,
    AfterDigit,
    AfterSep(char),
}

/// Stateful Chinese full-width punctuation converter (paired quotes + digit decimal/time separator).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PunctuationState {
    double_quote_open: bool,
    single_quote_open: bool,
    digit_sep: DigitSepState,
}

impl PunctuationState {
    pub(super) fn reset_digit_separator(&mut self) {
        self.digit_sep = DigitSepState::Idle;
    }

    pub(super) fn reset_quotes(&mut self) {
        self.double_quote_open = false;
        self.single_quote_open = false;
    }

    /// Reconciles quote parity after popping a single character from `context_before`.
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

    pub(super) fn mark_digit_committed(&mut self) {
        self.digit_sep = DigitSepState::AfterDigit;
    }

    /// Maps an ASCII punctuation character when full-width punctuation is enabled.
    /// Returns `Some(text)` if the character was converted to a committed string.
    pub(super) fn map(&mut self, ch: char, full_width: bool) -> Option<&'static str> {
        if !full_width {
            self.digit_sep = DigitSepState::Idle;
            return None;
        }
        if matches!(ch, ',' | '.' | ':') {
            match self.digit_sep {
                DigitSepState::AfterDigit => {
                    self.digit_sep = DigitSepState::AfterSep(ch);
                    return Some(match ch {
                        ',' => ",",
                        '.' => ".",
                        _ => ":",
                    });
                }
                DigitSepState::AfterSep(prev) if prev == ch => {
                    self.digit_sep = DigitSepState::Idle;
                    return Some(match ch {
                        ',' => "，",
                        '.' => "。",
                        _ => "：",
                    });
                }
                _ => {}
            }
        }
        self.digit_sep = DigitSepState::Idle;

        let mapped = match ch {
            ',' => "，",
            '.' => "。",
            ';' => "；",
            ':' => "：",
            '?' => "？",
            '!' => "！",
            '(' => "（",
            ')' => "）",
            '<' => "《",
            '>' => "》",
            '[' => "【",
            ']' => "】",
            '\\' => "、",
            '^' => "……",
            '_' => "——",
            '$' => "￥",
            '~' => "～",
            '"' => {
                let q = if self.double_quote_open { "”" } else { "“" };
                self.double_quote_open = !self.double_quote_open;
                q
            }
            '\'' => {
                let q = if self.single_quote_open { "’" } else { "‘" };
                self.single_quote_open = !self.single_quote_open;
                q
            }
            _ => return None,
        };
        Some(mapped)
    }
}
